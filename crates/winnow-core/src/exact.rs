//! Identical-files funnel: size → head → tail → full hash.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use blake3::Hasher as Blake3;
use rayon::prelude::*;
use tracing::debug;
use xxhash_rust::xxh3::xxh3_128;

use crate::cache::HashCache;
use crate::events::{ScanEvent, ScanWarning, Stage};
use crate::model::{DuplicateGroup, FileEntry, GroupId};
use crate::walk::{collapse_hard_links, wait_if_paused};

const CHUNK: usize = 4096;
const FULL_BUF: usize = 1024 * 1024;

pub(crate) struct ExactOutcome {
    pub groups: Vec<DuplicateGroup>,
}

pub(crate) fn find_identical(
    files: Vec<FileEntry>,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    events: &async_channel::Sender<ScanEvent>,
    cache: Option<Arc<HashCache>>,
) -> ExactOutcome {
    let _ = events.send_blocking(ScanEvent::stage(Stage::ComparingSizes));

    let files = collapse_hard_links(files);
    if cancel.load(Ordering::Relaxed) {
        if let Some(cache) = &cache {
            cache.finish_scan();
        }
        return ExactOutcome { groups: Vec::new() };
    }

    let mut by_size: HashMap<u64, Vec<FileEntry>> = HashMap::new();
    for file in files {
        by_size.entry(file.size).or_default().push(file);
    }
    let mut candidates: Vec<Vec<FileEntry>> =
        by_size.into_values().filter(|g| g.len() > 1).collect();

    let _ = events.send_blocking(ScanEvent::stage(Stage::CheckingContents));
    let done = Arc::new(AtomicU64::new(0));
    // Each pass (start of file, end of file, whole file) counts the files still in
    // play, from zero, so the bar shows how far the current pass is. One counter
    // across all passes reached "all done" after the first.
    let pass_ctx = |candidates: &[Vec<FileEntry>], pass: u8| {
        done.store(0, Ordering::Relaxed);
        let total = candidates.iter().map(|g| g.len() as u64).sum::<u64>();
        let _ = events.send_blocking(ScanEvent::Progress {
            done: 0,
            total,
            bytes_done: 0,
            eta_secs: None,
            pass,
            passes: PASSES,
        });
        total
    };

    // Head hash
    let total = pass_ctx(&candidates, 1);
    let ctx = RefineCtx {
        cancel,
        pause,
        events,
        done: &done,
        total,
        pass: 1,
        cache: cache.as_ref(),
    };
    candidates = refine_groups(candidates, &ctx, HashKind::Head);
    if cancel.load(Ordering::Relaxed) {
        if let Some(cache) = &cache {
            cache.finish_scan();
        }
        return ExactOutcome { groups: Vec::new() };
    }

    // Tail hash
    let ctx = RefineCtx {
        total: pass_ctx(&candidates, 2),
        pass: 2,
        ..ctx
    };
    candidates = refine_groups(candidates, &ctx, HashKind::Tail);
    if cancel.load(Ordering::Relaxed) {
        if let Some(cache) = &cache {
            cache.finish_scan();
        }
        return ExactOutcome { groups: Vec::new() };
    }

    // Full hash
    let ctx = RefineCtx {
        total: pass_ctx(&candidates, 3),
        pass: 3,
        ..ctx
    };
    candidates = refine_full(candidates, &ctx);
    if let Some(cache) = &cache {
        cache.finish_scan();
    }
    if cancel.load(Ordering::Relaxed) {
        return ExactOutcome { groups: Vec::new() };
    }

    let _ = events.send_blocking(ScanEvent::stage(Stage::GroupingResults));

    let mut groups = Vec::new();
    let mut next_id = 1u64;
    for files in candidates {
        if files.len() < 2 {
            continue;
        }
        groups.push(DuplicateGroup::from_files(GroupId(next_id), files));
        next_id += 1;
    }

    if !groups.is_empty() {
        let _ = events.send_blocking(ScanEvent::GroupsFound(groups.clone()));
    }

    debug!(groups = groups.len(), "identical funnel finished");
    ExactOutcome { groups }
}

#[derive(Clone, Copy)]
enum HashKind {
    Head,
    Tail,
}

struct RefineCtx<'a> {
    cancel: &'a AtomicBool,
    pause: &'a AtomicBool,
    events: &'a async_channel::Sender<ScanEvent>,
    done: &'a Arc<AtomicU64>,
    total: u64,
    /// 1-based pass number out of `PASSES`, reported with every Progress event.
    pass: u8,
    cache: Option<&'a Arc<HashCache>>,
}

/// Start of file, end of file, whole file.
const PASSES: u8 = 3;

fn refine_groups(
    groups: Vec<Vec<FileEntry>>,
    ctx: &RefineCtx<'_>,
    kind: HashKind,
) -> Vec<Vec<FileEntry>> {
    let mut next = Vec::new();
    for group in groups {
        if ctx.cancel.load(Ordering::Relaxed) {
            break;
        }
        wait_if_paused(ctx.pause, ctx.cancel);

        if group.len() < 2 {
            continue;
        }

        let hashed: Vec<(Option<[u8; 16]>, FileEntry)> = group
            .into_par_iter()
            .map(|file| {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return (None, file);
                }
                let digest = match kind {
                    HashKind::Head => hash_head_cached(&file, ctx.cache),
                    HashKind::Tail => hash_tail_cached(&file, ctx.cache),
                };
                let finished = ctx.done.fetch_add(1, Ordering::Relaxed) + 1;
                if finished % 32 == 0 {
                    let _ = ctx.events.send_blocking(ScanEvent::Progress {
                        done: finished.min(ctx.total),
                        total: ctx.total,
                        bytes_done: 0,
                        eta_secs: None,
                        pass: ctx.pass,
                        passes: PASSES,
                    });
                }
                (digest, file)
            })
            .collect();

        let mut map: HashMap<[u8; 16], Vec<FileEntry>> = HashMap::new();
        for (digest, file) in hashed {
            match digest {
                Some(d) => map.entry(d).or_default().push(file),
                None => {
                    let _ = ctx
                        .events
                        .send_blocking(ScanEvent::Warning(ScanWarning::Unreadable {
                            path: file.path.clone(),
                            message: "could not hash file".into(),
                        }));
                }
            }
        }
        next.extend(map.into_values().filter(|g| g.len() > 1));
    }
    next
}

fn refine_full(groups: Vec<Vec<FileEntry>>, ctx: &RefineCtx<'_>) -> Vec<Vec<FileEntry>> {
    let mut next = Vec::new();
    for group in groups {
        if ctx.cancel.load(Ordering::Relaxed) {
            break;
        }
        wait_if_paused(ctx.pause, ctx.cancel);

        // DECISION: two-file groups are fingerprinted like any other, not compared
        // byte by byte. Reading two files costs the same either way, but only a
        // fingerprint is kept in the hash cache, so a second scan of the same
        // folders skips the reading entirely.
        if group.len() < 2 {
            continue;
        }

        let hashed: Vec<(Option<[u8; 32]>, FileEntry)> = group
            .into_par_iter()
            .map(|file| {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return (None, file);
                }
                let digest = hash_full_cached(&file, ctx.cache, ctx.events, ctx.cancel);
                let finished = ctx.done.fetch_add(1, Ordering::Relaxed) + 1;
                if finished % 16 == 0 {
                    let _ = ctx.events.send_blocking(ScanEvent::CurrentFile {
                        path: file.path.clone(),
                    });
                    let _ = ctx.events.send_blocking(ScanEvent::Progress {
                        done: finished.min(ctx.total),
                        total: ctx.total,
                        bytes_done: 0,
                        eta_secs: None,
                        pass: ctx.pass,
                        passes: PASSES,
                    });
                }
                (digest, file)
            })
            .collect();

        // Save what was just read: a big group can take minutes, and a stopped or
        // closed scan should not lose the fingerprints it already paid for.
        if let Some(cache) = ctx.cache {
            let _ = cache.flush();
        }

        let mut map: HashMap<[u8; 32], Vec<FileEntry>> = HashMap::new();
        for (digest, file) in hashed {
            match digest {
                Some(d) => map.entry(d).or_default().push(file),
                None => {
                    let _ = ctx
                        .events
                        .send_blocking(ScanEvent::Warning(ScanWarning::Unreadable {
                            path: file.path.clone(),
                            message: "could not full-hash file".into(),
                        }));
                }
            }
        }
        next.extend(map.into_values().filter(|g| g.len() > 1));
    }
    next
}

fn hash_head_cached(file: &FileEntry, cache: Option<&Arc<HashCache>>) -> Option<[u8; 16]> {
    if let Some(cache) = cache {
        if let Some(hit) = cache.lookup_head(file) {
            let _ = cache.touch(file);
            return Some(hit);
        }
    }
    let digest = hash_head(&file.path, file.size)?;
    if let Some(cache) = cache {
        cache.store_head(file, digest);
    }
    Some(digest)
}

fn hash_tail_cached(file: &FileEntry, cache: Option<&Arc<HashCache>>) -> Option<[u8; 16]> {
    if let Some(cache) = cache {
        if let Some(hit) = cache.lookup_tail(file) {
            let _ = cache.touch(file);
            return Some(hit);
        }
    }
    let digest = hash_tail(&file.path, file.size)?;
    if let Some(cache) = cache {
        cache.store_tail(file, digest);
    }
    Some(digest)
}

/// Files at least this big report progress while they are read.
const REPORT_FROM: u64 = 256 << 20;
/// How many bytes pass between two reports of a big file.
const REPORT_EVERY: u64 = 64 << 20;

fn hash_full_cached(
    file: &FileEntry,
    cache: Option<&Arc<HashCache>>,
    events: &async_channel::Sender<ScanEvent>,
    cancel: &AtomicBool,
) -> Option<[u8; 32]> {
    if let Some(cache) = cache {
        if let Some(hit) = cache.lookup_full(file) {
            let _ = cache.touch(file);
            return Some(hit);
        }
    }
    let mut next_report = REPORT_EVERY;
    let digest = hash_full(&file.path, cancel, |read| {
        if file.size >= REPORT_FROM && read >= next_report {
            next_report = read + REPORT_EVERY;
            let _ = events.send_blocking(ScanEvent::Reading {
                path: file.path.clone(),
                done: read,
                total: file.size,
            });
        }
    })?;
    if let Some(cache) = cache {
        cache.store_full(file, digest);
    }
    Some(digest)
}

fn hash_head(path: &Path, size: u64) -> Option<[u8; 16]> {
    let mut file = File::open(path).ok()?;
    let mut buf = vec![0u8; CHUNK.min(size as usize)];
    let n = file.read(&mut buf).ok()?;
    Some(xxh3_128(&buf[..n]).to_le_bytes())
}

fn hash_tail(path: &Path, size: u64) -> Option<[u8; 16]> {
    if size <= CHUNK as u64 {
        return hash_head(path, size);
    }
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::End(-(CHUNK as i64))).ok()?;
    let mut buf = [0u8; CHUNK];
    let n = file.read(&mut buf).ok()?;
    Some(xxh3_128(&buf[..n]).to_le_bytes())
}

/// Hash a whole file. `progress` gets the bytes read so far after every block;
/// a cancelled scan stops reading (and gives no digest) instead of finishing a
/// multi-gigabyte file nobody wants any more.
fn hash_full(path: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64)) -> Option<[u8; 32]> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Blake3::new();
    let mut buf = vec![0u8; FULL_BUF];
    let mut read = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        read += n as u64;
        progress(read);
    }
    Some(*hasher.finalize().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FolderRole;
    use crate::model::RootId;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use tempfile::tempdir;

    fn entry(path: &Path) -> FileEntry {
        let meta = fs::metadata(path).unwrap();
        FileEntry {
            path: path.to_path_buf(),
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime_ns: meta
                .mtime()
                .saturating_mul(1_000_000_000)
                .saturating_add(meta.mtime_nsec()),
            btime_ns: None,
            root: RootId(0),
            root_role: FolderRole::Normal,
        }
    }

    #[test]
    fn finds_identical_and_ignores_different_same_size() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        let c = dir.path().join("c.bin");
        fs::write(&a, b"same-bytes-content!!").unwrap();
        fs::write(&b, b"same-bytes-content!!").unwrap();
        fs::write(&c, b"different-content!!!").unwrap();
        assert_eq!(
            fs::metadata(&a).unwrap().len(),
            fs::metadata(&c).unwrap().len()
        );

        let (tx, rx) = async_channel::unbounded();
        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);
        let files = vec![entry(&a), entry(&b), entry(&c)];
        let out = find_identical(files, &cancel, &pause, &tx, None);
        while rx.try_recv().is_ok() {}
        assert_eq!(out.groups.len(), 1);
        assert_eq!(out.groups[0].files.len(), 2);
    }

    #[test]
    fn warm_rescan_reuses_hash_cache() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        fs::write(&a, b"cached-identical-bytes").unwrap();
        fs::write(&b, b"cached-identical-bytes").unwrap();
        let db = dir.path().join("hashes.db");
        let cache = Arc::new(HashCache::open(&db).unwrap());

        let (tx, rx) = async_channel::unbounded();
        let cancel = AtomicBool::new(false);
        let pause = AtomicBool::new(false);
        let files = vec![entry(&a), entry(&b)];
        let out = find_identical(files, &cancel, &pause, &tx, Some(Arc::clone(&cache)));
        while rx.try_recv().is_ok() {}
        assert_eq!(out.groups.len(), 1);
        // A pair is fingerprinted, and the fingerprint is kept for next time.
        assert!(cache.lookup_full(&entry(&a)).is_some());
        assert!(cache.lookup_full(&entry(&b)).is_some());

        // Second pass should hit the cache for unchanged files.
        let files = vec![entry(&a), entry(&b)];
        let out2 = find_identical(files, &cancel, &pause, &tx, Some(cache));
        while rx.try_recv().is_ok() {}
        assert_eq!(out2.groups.len(), 1);
        assert_eq!(out2.groups[0].files.len(), 2);
    }
}
