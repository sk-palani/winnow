# Winnow — Spec

Product behaviour, safety rules, screens and milestones. How the code is built lives in [`ARCHITECTURE.md`](ARCHITECTURE.md). Screen designs: `docs/screens/*.svg`.

> **Name:** Winnow · **App ID:** `io.github.sk_palani.Winnow` · **Licence:** GPL-3.0-or-later  
> Repo: https://github.com/sk-palani/winnow  
> (Underscore in the app ID replaces the hyphen in the GitHub username — Flathub rule.)

Build milestones in order. Do not skip the safety rules.

---

## 1. Product

| | |
|---|---|
| **Who** | Everyday Linux users with messy folders, photo libraries on several drives, old backups |
| **Promise** | Find duplicates fast, explain them clearly, never lose the only copy |
| **Brand line** | Keep the grain, lose the chaff. |
| **Modes** | Identical files · Matching folders (from identical scan) · Similar images · (Similar videos later) |
| **Platform** | GNOME Flatpak |

**Principles** ([GNOME HIG](https://developer.gnome.org/hig/principles.html)):

1. **Safety first.** Trash by default, with Undo. Prefer Undo over confirm. Confirm only what cannot be undone.
2. **Plain language.** "Very similar", not "Hamming distance ≤ 5". "Frees 3.4 GB", not "1,204 files".
3. **Explain every keep.** Badge the reason ("Kept: Keep folder").
4. **Stay responsive.** UI usable while scanning. Results stream in.
5. **Native look.** libadwaita, system accent, light and dark.

---

## 2. Safety rules

Enforce in `winnow-core`, with a test for each.

1. No permanent delete — only `gio::File::trash` (or verified hard-link / move).
2. At least one copy in a group always survives.
3. Files in a **Keep** folder can never be selected.
4. Re-`stat` before acting. Skip if size, mtime or inode changed. Identical mode: re-check the kept copy still matches.
5. Do not follow symlinks by default. A symlink is not a duplicate of its target.
6. Hard links are not duplicates — same `(dev, inode)` is one entry.
7. Skip `/proc`, `/sys`, `/dev`, `/run` (except `/run/media`). Do not cross filesystems unless enabled.
8. Smart Select ties → **Needs review**, never a random pick.
9. Manual choices win unless the user turns that off.
10. Journal every destructive batch (Undo, crash recovery, Recent Scans).

---

## 3. Decisions and actions

### Folder roles
**Keep** (never removed) · **Normal** · **Clean up** (prefer removing from here). Set on Setup and in Smart Select.

### Smart Select
Ordered rules. First rule that separates copies wins. All ties → Needs review, nothing selected. Those groups get a warning badge; the sidebar counts them.

Rule 1 is fixed: Keep folder, then Clean-up folders lose. Users reorder the rest.

| Rule | Modes | Options |
|---|---|---|
| Isn't temporary (Downloads, Desktop, `/tmp`, Trash, temp) | both | |
| Cleanest name (penalise `(1)`, `- Copy`, `Copy of`, `_2`, …) | both | |
| Internal / external drive | both | Internal / External |
| Path depth | both | Deepest / Shortest |
| Oldest / newest | both | Similar: date taken → created. Identical: created → modified |
| Preferred folder (user order) | both | folder list |
| Inside a project (`.git`, `Cargo.toml`, `package.json`, …) | Identical | |
| Inside a media library (`~/Music`, `~/Videos`, `~/Pictures`) | Identical | |
| Best quality (resolution → size → format) | Similar | Resolution / File size |
| Still has photo info (EXIF) | Similar | |
| Sharpest | Similar | |
| Original vs edited | Similar | Prefer original / edited |

**Presets:** Identical — General · Downloads · Backups · Media Library. Similar — Photos · Screenshots · Backups · Custom.

**Defaults:** Identical General: Keep → not temporary → clean name → internal → deepest → oldest. Similar Photos: Keep → best quality → photo info → clean name → oldest.

Footer: live "Selects N · frees X GB" and Needs-review count. "Don't change groups I edited by hand" on by default.

### Matching folders
When two directories contain the **same set of files** (same relative paths and identical contents), show them as a **Matching folders** group — e.g. `foo` and `foo (Copy)`.

- **How:** After the identical-files funnel, fingerprint each directory from its children’s relative paths + full content hashes already computed. No second full-file read.
- **Intensity:** Cheap in-memory pass over walk results (sort + hash of fingerprints). Disk cost is already paid by identical mode.
- **UI:** Separate section or filter on Identical results (“Matching folders”). Folder icon, item count, reclaimable = size of all but one tree.
- **Nested trees:** If a parent directory is in a match group, do not also list its nested matching children as separate reclaimable groups (avoids double-counting). User can still see file-level groups inside.
- **Safety:** Same rules as files — at least one folder copy survives; Keep-folder trees never selected; re-stat / re-verify before Trash; Trash moves the whole selected tree via GIO (Undo still applies).
- **Not v1-blocking for Similar images** — lands as its own milestone after Identical UI.

### Actions
1. **Move to Trash** — immediate, no confirm, Undo toast (~10 s). Welcome copy must say files go to Trash and can be put back. Recent Scans can **Restore** a journaled batch still in Trash. `Delete` key = same as the button. For Matching folders, Trash removes the selected directory trees.
2. **Hard links** — same filesystem only. Mixed disks: row disabled ("not available for files on different disks"). Same disk: confirm dialog; note that other disks cannot be linked. Re-hash → temp link → atomic `rename`. Not used for whole-folder matches.
3. **Move to a folder…** — originals leave their folders. Across disks: copy → BLAKE3 verify → delete source.

### Journal
`$XDG_DATA_HOME/winnow/journal/<timestamp>.jsonl`. Undo, crash messages, Recent Scans. Open = reopen results. Restore = put back files still in Trash.

### Saved Sessions
Reusable scan setups (not results). Each session stores folders + roles, exclude patterns, and scan options (min size, hidden, cross-fs, mode).

- Path: `$XDG_DATA_HOME/winnow/sessions/<id>.json`
- Welcome lists them under **Saved Sessions**. **Open** loads Setup. **Delete** removes the setup only (never deletes user files).
- Setup has **Save Session…** (name prompt). Saving again with the same name updates that session.
- Distinct from **Recent Scans** (journal of Trash / hard-link batches).

---

## 4. While scanning

- Review and trash only **finished** groups. Growing groups show **Still scanning** and cannot be selected.
- Progress page: **Results** returns without stopping; **Pause** and **Cancel** are separate; **Review results so far** goes to results. Details on the compact panel opens progress without cancelling.
- List never jumps under the cursor. New groups wait behind **Show N new groups** under the sort control. Accent dots mark rows already inserted. List scrolls above the progress panel.
- Compact sidebar panel: stage, Pause/Stop, bar + ETA, current file (~4 Hz), step marks, Details.
- Virtualised `ListView` / `GridView`. Lazy thumbnails; prefer `~/.cache/thumbnails`.
- Notify when a scan finishes in the background. Inhibit suspend during a scan.

---

## 5. Screens

Designs in `docs/screens/` (and `dark/`). Mockups may use a fixed accent; the app uses the system accent.

| File | Screen | Notes |
|---|---|---|
| `0-home.svg` | Home (start screen) | Two cards: Disk Catalog (live status, the one suggested action) and Find Duplicates. Search across every disk. Plugged In Now with Browse and Sync. Saved Sessions and Recent Scans move here from Welcome |
| `1-welcome.svg` | Find Duplicates start | Reached from the Find Duplicates card; Back returns to Home. Trash + put back copy. Continue restores the last setup; Add Folders… extends it. Saved Sessions: Open / Delete. Recent Scans: Restore |
| `2-scan-setup.svg` | New scan | Folder roles, excludes (files + folders), Save Session…, Identical / Similar. Similarity scale only for Similar. Advanced Options = this scan, from Preferences |
| `3-scanning.svg` | Progress | Results / Pause / Cancel. Review results so far. Unreadable → warning → screen 11 |
| `4-results.svg` | Identical results | Needs-review count + badges. One search field. Kept reason badge. Hard links disabled across disks. Move to folder says originals leave. Matching-folders filter/section when folder groups exist |
| `5-similar-images.svg` | Similar results | Grid scrolls. Pinned photo sort (best quality default; kept stays first). Compare opens `5-compare.svg` |
| `5-compare.svg` | Compare | 100% crop vs softer lower-res. Back to group |
| `6-confirm-dialog.svg` | Hard-link confirm | Same-disk only. Trash never uses this |
| `7-smart-select-images.svg` | Smart Select (images) | Over similar page; fits window |
| `8-smart-select-files.svg` | Smart Select (files) | Over identical page |
| `9-scan-in-background.svg` | Review while scanning | New-groups pill, Still scanning, panel below list |
| `10-preferences.svg` | Preferences | Defaults for new scans. No local AI until that feature ships |
| `11-scan-problems.svg` | Left Out | Retry only for "file changed". View on every skip row. Copy Report. No Retry All |
| `12-disks.svg` | Disks | Totals across all disks (disks, files, recorded size, plugged in) and what still needs doing. Each disk shows recorded size against the drive and free space, encrypted size, what is on it by type, sync date, fingerprint mode, last verify, plugged-in and health badges, and Partial if the last sync did not finish. Search across all disks. A running sync shows as a banner with Show |
| `13-add-disk.svg` | Add a Disk | Detected drives, External / Internal. Mount & Add for unmounted partitions; a disk already catalogued says so and offers Resync. Choose a Folder Instead as the fallback |
| `14-disk-scanning.svg` | Disk scan (live) | Progress by bytes, speed, time left, current file, contents by type growing, problems as they happen. Pause / Stop keep what was saved |
| `15-disk-synced.svg` | Sync result | New / changed / removed, what changed (first 20), read speed, space. Also shown for a stopped or interrupted sync |
| `16-disk-detail.svg` | One disk: Manage tab | Fingerprinting mode, Left-Out Folders, Resync / Check Health / Verify, health and verification results |
| `17-disk-browse.svg` | One disk: Browse tab | Sort (A-Z, Z-A, Last / First Modified, Largest / Smallest First), Rescan this folder and Open in Files share the search line. Search and the suggested searches work inside the open folder and below it (heading names it): Large Files, Large Folders, Dense Folders, Disk Images, Videos, Photos, Archives, Documents, Duplicates (identical copies inside the folder), Encrypted Folders, Empty Folders, Unreadable. Works with the disk unplugged. Breadcrumbs, folders with totals, files in pages of 300, search inside the disk; picking a hit jumps to its folder. Open in Files when plugged in |
| `18-disk-overview.svg` | One disk: Overview tab | Contents by type and shadow state. A fourth tab, Drive, holds model, serial and filesystem |

Regenerate: `python3 docs/screens/make_screens.py` and `--dark`. Shortcuts and About use stock GNOME dialogs.

### Styling
No hard-coded colours. Use libadwaita classes and named colours. One `.suggested-action` and one `.destructive-action` per view. Success / warning / accent for their meanings only. Never colour alone (lock + badge, checkbox + border).

Shortcuts: `Ctrl+O` folders, `Ctrl+Enter` start, `Space` preview/toggle, `Ctrl+A` select all but kept, `Delete` trash (no confirm), `Ctrl+Z` undo, `Ctrl+F` search, `Esc` close dialog (does not cancel a scan).

---

## 6. Settings

GSettings `io.github.sk_palani.Winnow`: window size/maximized; defaults for new scans (mode, similarity, min size, hidden, cross-fs, …). Named **Saved Sessions** live as JSON under `$XDG_DATA_HOME/winnow/sessions/` (folders, roles, excludes, options) — not only in GSettings. The last setup is also written to `$XDG_DATA_HOME/winnow/last-session.json` and restored on the next launch, so folders and scan options are still there without saving a name.

---

## 6b. Disk shadows

A **shadow** is the offline record of one disk: every file's path, size, modified time and BLAKE3 hash, the folder tree with totals, what is on the disk by type, the last scan's findings, and SMART health history. It lives in `$XDG_DATA_HOME/winnow/catalog.db` (user data, back it up) and works with the disk unplugged.

- **Detection.** Drives and partitions come from the system (`lsblk`), grouped External / Internal. Unmounted partitions are mounted on pick (`udisksctl`). System volumes are left out. A disk is the same disk by filesystem UUID, whatever it is named.
- **Sync, not rescan.** First scan and **Resync** are the same operation: only new and changed files are read; files gone from the disk leave the shadow.
- **Resumable.** Hashes are saved in small batches while reading. A stopped, crashed or unplugged scan keeps what it saved, deletes nothing, and the next sync carries on. Rows are only removed when a scan completes in full, and never under a folder that could not be listed.
- **Fingerprinting modes.** *Every byte* (default) proves copies identical. *Fast* fingerprints only the first and last 5% of each file (at least 64 KB and at most 8 MB from each end), plus the size, and reads small files whole when that would not save at least half: a 3 MB photo costs about 0.3 MB, a 4 GB video 16 MB. A match is only *probable* (flagged `sampled`), and verify cannot see damage in the middle. The mode is saved with each disk and used again by the next resync, also after a restart or crash, so a resync never redoes in another mode what an earlier run already did. A sampled fingerprint only matches one made with the same percentage, so use one mode across disks: fast on big media, but a match is only *probable* (flagged `sampled`), and verify cannot see damage in the middle. *Names only* reads nothing; it records names, sizes, times and folders so browse and name search work within minutes, and a later sync in a stronger mode upgrades those rows. A sync never downgrades a stronger fingerprint. Quick and names-only rows are never treated as proven copies by the replication report.
- **Rename and remove.** A disk can be renamed (names are unique). Removing takes it off the list and out of searches but keeps everything recorded (soft delete); adding the same disk again, found by its filesystem, puts it back and the next sync reads only what changed. Removed disks are listed under Removed Disks on the Disks page with a Restore button. The list icon and a text label tell a folder, an external drive, an internal drive, an SD card, a USB flash drive and a phone apart, and names drives as HDD, SSD or NVMe where the kernel says so (rotational flag and bus; a USB stick is guessed from USB + removable + flash + under 512 GB). The kind is detected when the disk is added (card readers and MMC cards from the drive's model and kernel type, phones mounted over MTP from their GVFS path) and can be corrected in This Entry; a correction survives later syncs; plugged-in and health are icons with tooltips.
- **Parallel syncs with a queue.** Several disks can sync at once: up to 2 at a time, and never two on the same physical drive (matched by drive serial or WWN, so two partitions of one disk take turns). Anything else waits in a queue; each sync, running or waiting, is a row on the Disks page (Show / Cancel), says what it is waiting for, and has its own Pause and Stop on its page. A sync whose page nobody is viewing when it ends reports its result in a toast. Health checks and verifies still run alone, and not while a sync is active.
- **Administrator access (optional, cargo feature `elevated`, personal use).** Folders the user cannot open are marked unreadable. Where `pkexec` exists, a sync can be run with read-only administrator access: a tick when adding a disk, "Resync With Administrator Access" in Manage, and "Read with Administrator Access…" under unreadable folders in Browse. The app starts `pkexec winnow elevated-scan`; that process at once becomes the calling user again keeping only `CAP_DAC_READ_SEARCH` (read any file, nothing else; it cannot write or regain root), runs the normal catalog scan so the catalog stays user-owned, and streams events as JSON lines (stdin: `cancel`, `pause`, `resume`). Not for Flatpak (no `pkexec` in the sandbox); build without it via `--no-default-features`.
- **Unlock encrypted folders.** A vault in the Encrypted Folders results has Unlock (Open once unlocked, plus Lock). Winnow runs the installed `encfs`, `gocryptfs` or `cryfs` with the password on standard input (never in arguments or logs), mounts it under `$XDG_RUNTIME_DIR/winnow-vaults` (mode 0700) and opens it in the default file manager. Lock unmounts with `fusermount3 -u` and fails harmlessly if the folder is in use. "Remember in the keyring" (off by default) stores the password with libsecret under the disk's filesystem UUID and the vault's folder; a saved password is tried first, a failure falls back to asking, and Forget removes it. The catalog never holds passwords. Needs the disk plugged in and mounted. Cryptomator and securefs are listed but not unlockable yet.
- **Disconnect.** On a connected disk, Manage offers Unmount and Unmount and Power Off (through the desktop's disk service, the same as Files or GNOME Disks). Only removable-media mount points (/run/media, /media, /mnt) are offered; system filesystems never are. Refused while a scan or job runs. A busy disk reports the system's reason and nothing is forced.
- **Encrypted folders.** A folder holding an EncFS, gocryptfs, CryFS, securefs or Cryptomator volume (found by its marker file, e.g. `.encfs6.xml`) is not listed or fingerprinted: its contents are ciphertext with scrambled names. It is recorded as one entry marked encrypted, with the total file count and size (stat only), which also count towards the folders above it. Browse shows it with a lock and no way in; Overview lists them. Files recorded under it by an earlier sync are dropped when the next sync completes.
- **Gentle on old disks.** Two reader threads, files read in path order, one pause/stop control, system kept awake while reading.
- **Live view.** Phase, progress by bytes, speed, time left, current file, contents by type, problems as they happen (screen 14). Result and what changed afterwards (screen 15).
- **Safety.** The catalog never writes to a scanned disk. Verify re-reads files and reports `corrupt` only when size and mtime still match but the bytes do not.
- **Captured on the first read:** inode and link count, symlinks, empty folders, skipped folders and why, unreadable paths and I/O errors, read speed, space used and free, the drive's partition layout, optional similar-image fingerprint. Content-derived data is the only thing that needs a full re-read to add later.

## 7. Later (not v1)

- **Similar videos** — sample frames, dHash, duration within 2%.
- **Consolidate mode** — multi-drive photo library wizard.
- **Junk sorting** — memes / screenshots / forwards; optional on-device CLIP later.
- **Local AI** — download on demand, never in Flatpak; default from hardware check.

---

## 8. Milestones

Each ends with `cargo test --workspace`, `cargo clippy -- -D warnings`, and a quick screen check.

| # | Done when |
|---|---|
| **M0** Scaffold | Workspace, Meson, window opens. CI: fmt, clippy, tests. Human writes Flatpak manifest |
| **M1** Identical core | Walk, funnel, hard-link collapse, pause/cancel, events. CLI JSON. Safety tests |
| **M2** Scan UI | Screens 1–4. Trash + Undo toast. Hard-link confirm only on one disk. Journal |
| **M3** Smart Select | Roles, rules, reasons, Needs review, dialog 8, presets, manual protect |
| **M4** Live scan + cache | Streaming, new-groups pill, panel (9), SQLite cache, notify, inhibit. Meet perf targets |
| **M5** Similar images | Hash, BK-tree, slider, grid, compare, image rules + dialog 7 |
| **M6** Matching folders | Folder fingerprints from identical scan; results section; whole-tree Trash + safety tests |
| **M7** Extras / Flathub | Hard links, move to folder, prefs, Left Out, shortcuts, i18n, metainfo, lint, tag, AI disclosure filled |
| **M8** Disk shadows | Offline catalog of every disk you own: auto-detected drives, live resumable scan, resync, health snapshots, verify, browse and search without the disk plugged in (screens 12–18). Replication report (folders with fewer than 2 copies on distinct drives) is the next step |
| **M8+** | Videos, consolidate, junk, local AI |

---

## 9. Packaging

- Runtime: latest `org.gnome.Platform`. Rust: `org.freedesktop.Sdk.Extension.rust-stable`.
- Permissions: `--filesystem=home`, `/media`, `/run/media`. Network only if local-AI download exists.
- Real paths needed — document portal alone is not enough. Say so in metainfo.
- External Trash: `.Trash-$UID` via GIO.

### Flathub AI policy
Disclose AI-generated code. **No AI in the Flatpak manifest or submission text.** Agents do not open Flathub PRs or write commit/PR/review text. Log work in `AI-DISCLOSURE.md`. Human reviews and commits.

---

## 10. Glossary

- **Group** — identical or similar files together.
- **Matching folders** — directories with the same relative file set and contents.
- **Reclaimable space** — bytes freed if all but one copy go.
- **Folder role** — Keep / Normal / Clean up.
- **Needs review** — Smart Select tied; nothing selected.
- **Head / tail hash** — first or last 4 KB, cheap reject.
- **% alike** — for similar images: `round(100 × (1 − Hamming/64))`.
