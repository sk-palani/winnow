# Winnow — Architecture

How the app is structured. Product behaviour is in [`SPEC.md`](SPEC.md). Setup: [`DEVELOPMENT.md`](DEVELOPMENT.md).

---

## 1. Stack

| Area | Choice |
|---|---|
| Language | Rust (stable) |
| UI | GTK 4, libadwaita ≥ 1.7, Blueprint (`.blp`) |
| Build | Cargo workspace + Meson (GResources, i18n, install). Flatpak for release |
| Parallelism | `rayon` + I/O worker threads |
| UI ↔ engine | `async-channel` → GLib main loop |
| Walk | `jwalk` with prune in `process_read_dir` |
| Excludes | `globset` (one compiled matcher) |
| Hash | xxh3-128 (head/tail), BLAKE3 (full) |
| Cache | `rusqlite` bundled, WAL |
| Images | `image`, `image_hasher`, `kamadak-exif`, `turbojpeg` (optional `libheif-rs`) |
| FS | `rustix` (`statx`, `fadvise`) |
| Errors | `thiserror` (core), `anyhow` (app), `tracing` |
| Tests | built-in, `tempfile`, `proptest` |
| Later | FFmpeg frames, `ort` for optional local AI |

`winnow-core` has **no** GTK/GLib dependency.

---

## 2. Layout

```
winnow/
├── Cargo.toml                 # workspace
├── meson.build
├── build-aux/                 # Flatpak manifest — human only
├── resources/                 # icon and identity source (not installed)
├── data/                      # desktop, metainfo, gschema, installed icons
├── crates/
│   ├── winnow-core/          # engine, headless tests
│   │   └── src/               # config, walk, exact, similar, folders,
│   │                          # sessions, journal, select, actions, verify,
│   │                          # events, cache…
│   ├── winnow-cli/           # headless CLI
│   └── winnow-gtk/           # app: pages, widgets, dialogs, ui/*.blp
├── docs/                      # SPEC, ARCHITECTURE, screens
└── tests/fixtures/            # generated trees, not committed binaries
```

---

## 3. Threads and events

```
 GTK main thread                         winnow-core workers
 ───────────────                         ───────────────────
 Pages / widgets ── ScanConfig ──▶ Scanner::start → ScanHandle
        ▲                               walk → size → hash → group
        └──── ScanEvent ◀────────────── (rayon + I/O threads)
              ≤ 10 batches / second
```

`ScanHandle`: `pause()`, `resume()`, `cancel()` — flags checked between files (and every 8 MB in large files).

```rust
pub enum ScanEvent {
    StageChanged { stage: Stage, index: u8, total: u8 },
    Progress { done: u64, total: u64, bytes_done: u64, eta_secs: Option<u64> },
    CurrentFile { path: PathBuf },       // sampled
    GroupsFound(Vec<DuplicateGroup>),  // batched
    GroupUpdated(DuplicateGroup),
    Warning(ScanWarning),
    Finished(ScanSummary),
    Cancelled,
}
```

Core sends freely. One coalescer thread flushes about every 100 ms.

### Core model (sketch)

```rust
FileEntry { path, dev, ino, size, mtime_ns, btime_ns, root }
FolderRole { Keep, Normal, CleanUp }
DuplicateGroup { id, kind, files, reclaimable_bytes }
GroupMember { file, similarity, image, selected, decision, manual }
SavedSession { id, name, updated_unix_ms, config: ScanConfig }
```

### Persistence

| Store | Path | Purpose |
|---|---|---|
| Hash cache | `$XDG_CACHE_HOME/winnow/hashes.db` | Warm rescans (M4) |
| Journal | `$XDG_DATA_HOME/winnow/journal/*.jsonl` | Trash / hard-link batches, Undo, Recent Scans |
| Saved sessions | `$XDG_DATA_HOME/winnow/sessions/<id>.json` | Named setups: roots, roles, excludes, options |
| Last session | `$XDG_DATA_HOME/winnow/last-session.json` | Previous folders, roles, excludes and scan options, restored on startup |

`SessionStore` in `winnow-core` (no GTK): `list`, `load`, `save`, `delete`. The GTK welcome page lists sessions; Setup calls `save` after a name dialog.

---

## 4. Engine

### Walk and excludes
- Roots with roles; exclude patterns; options: min size (1 KB), hidden off, symlinks off, cross-fs off.
- gitignore-like: `*`, `**`, `~/`, name-only patterns match any depth.
- Prune directories before descending. Always skip `/proc`, `/sys`, `/dev`, app/Flatpak caches, Trash.
- Setup shows live match counts (cheap capped walk). Suggestion chips: `.cache`, `Trash`, `*.part`, `__pycache__`, `Steam`, `.git`, `node_modules`.
- Zero-byte files ignored in Identical mode.

### Identical funnel

| Stage | Work |
|---|---|
| Walk | `statx` metadata |
| Group by size | drop unique sizes |
| Collapse hard links | same `(dev, ino)` |
| Head hash | first 4 KB, xxh3-128 |
| Tail hash | last 4 KB, xxh3-128 |
| Full hash | BLAKE3, 1 MB buffer |
| Pairs shortcut | exactly 2 files → stream compare, stop early |

SSD/NVMe: 8–16 parallel readers. HDD: one reader per disk, order by inode. `posix_fadvise(SEQUENTIAL)` then `DONTNEED`.

### Matching folders (post-identical)
- Input: every `FileEntry` with its BLAKE3 (or size+hash key from the funnel).
- For each ancestor directory under a scan root, build fingerprint = BLAKE3 over sorted lines `relpath\0hexhash\n` (and a marker for empty dirs).
- Group directories with identical fingerprints and ≥ 2 members. Drop groups that are nested under another matching-folder group’s reclaim set.
- Reclaimable bytes = sum of file sizes in the tree × (copies − 1).
- Module: `folders.rs` in `winnow-core` (no GTK).

### Cache
`$XDG_CACHE_HOME/winnow/hashes.db`. Valid when `(dev, ino, size, mtime_ns)` match. Drop unseen after 90 days. Batch inserts (~500 / txn).

### Similar images
- JPEG/PNG/WebP/TIFF/GIF; HEIC optional; RAW via embedded preview if present.
- Decode cheap: EXIF JPEG thumb ≥ 160 px when present, else full decode then shrink to ≤ 256 px (hash only needs 8×8). Orient before hash. Parallelise with rayon. JPEG 1/8 via turbojpeg later.
- Dual hash over center 80% crop: DoubleGradient (BK-tree) + Mean; distance = max(dg, mean). Centre crop cuts shared screenshot chrome. pHash in Accurate mode later. No all-pairs.
- Thresholds: Identical 1 · Nearly identical 2 · Very similar 5 (default) · Similar 8 · Loosely similar 12.
- Identical is the same picture with only size or colour changed (longest-edge scale ≤ 32, aspect skew ≤ 1.05). That pair stays in the group at every looser stop, even when the stop's own scale cap is tighter.
- Cluster around a reference (highest res, then size). `% alike` = `round(100 × (1 − d/64))`.
- Results slider regroups from cache (&lt; 200 ms target for 100k). Keep ticks; kept stays unticked; only in-threshold photos stay in the group.

### Performance (NVMe laptop, ~200k files)
- Walk + size group &lt; 10 s. Warm rescan &lt; 15 s total.
- UI frame &lt; 16 ms. No heavy work on the main thread.

---

### Catalog (disk shadows)

`catalog` (schema, search, verify, health records), `catalog_scan` (live scanner), `keys` (stable row keys), `upgrade` (file-table layout and the one-time rewrite), `detect` (drives and mounting), `health` (SMART). SQLite, WAL, opened per thread.

| Table | Holds |
|---|---|
| `disks` | label, filesystem UUID/label/type, drive serial/WWN/model/size, `uid` (the key its rows are made from, set once), `root_rel` (where under its mount the last sync started) |
| `files` | per disk, keyed `(disk_id, id)`: `id` and `dir_id` are 16-byte UUID v5 keys (below), the whole `path`, size, mtime, BLAKE3 `hash` (indexed), inode, link count, optional image `phash`. Indexes: hash, `(disk_id, dir_id)`, `(disk_id, size DESC)` |
| `dirs` | every folder incl. empty ones: parent, recursive file count and bytes |
| `symlinks`, `disk_types`, `disk_layout` | links and targets; contents by type; partition table at last scan |
| `scan_runs`, `scan_issues` | one row per sync with its JSON report; problems found |
| `health`, `verifies` | SMART snapshots; content verify results |

`Catalog::start_scan` runs a scan on its own thread and returns a `CatalogScanHandle` (pause, resume, cancel) plus an `async_channel` of `CatalogEvent` (`Stage`, `Walk`, `Plan`, `Progress`, `Issue`, terminal `Finished`/`Cancelled`/`Interrupted`). Phases: walk (stat only) → plan (new / changed / unchanged against the stored rows) → read (two threads hash; results flow to one writer that saves every 200 files or 2 s) → save (drop rows whose path was not walked, rebuild `dirs`, types, layout). Schema upgrades run in `catalog_scan::migrate` keyed on `PRAGMA user_version`.

**Row keys (layout v8).** A file's `id` is UUID v5 of `file\0<disk uid>\0<path>` and its `dir_id` is the same for `dir\0<disk uid>\0<folder>`, under the namespace `uuid5(DNS, "io.github.sk_palani.Winnow")`. The same file on the same disk always gets the same key, so a sync writes by key with no lookup. A move is a new key (a new row). The namespace and name formats are frozen (`keys.rs` pins them to values from Python's `uuid5`). Queries that look a folder up by `dir_id` say `INDEXED BY files_dir`: left to itself SQLite scans the disk's whole primary key for each folder. Opening an older catalog copies it to `catalog.db.before-v8` and rewrites `files` in one transaction (`upgrade::rebuild_files`); the GUI shows progress (`upgrade_ui`).

GTK side: `catalog_ui/home` (the start screen), `catalog_ui` (Disks page, detail page), `catalog_ui/picker` (detected drives, hot-plug refresh via `gio::VolumeMonitor`), `catalog_ui/scan_view` (the live page and the result).

## 5. Testing

- Fixtures: identical copies, same-size different content, hard links, symlinks, loops, empty/unreadable/excluded, resized/recompressed/EXIF/rotated images.
- Unit: funnel stages, globs, name scorer, each Smart Select rule.
- Property: every rule chain leaves ≥ 1 unselected and never selects Keep-folder files.
- Actions: trash/undo; skip if file changed; hard link same-fs only.
- Benches: hash 10k files; BK-tree 100k hashes.
