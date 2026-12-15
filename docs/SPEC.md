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
| `1-welcome.svg` | Welcome | Trash + put back copy. Continue restores the last setup; Add Folders… extends it. Saved Sessions: Open / Delete. Recent Scans: Restore |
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

Regenerate: `python3 docs/screens/make_screens.py` and `--dark`. Shortcuts and About use stock GNOME dialogs.

### Styling
No hard-coded colours. Use libadwaita classes and named colours. One `.suggested-action` and one `.destructive-action` per view. Success / warning / accent for their meanings only. Never colour alone (lock + badge, checkbox + border).

Shortcuts: `Ctrl+O` folders, `Ctrl+Enter` start, `Space` preview/toggle, `Ctrl+A` select all but kept, `Delete` trash (no confirm), `Ctrl+Z` undo, `Ctrl+F` search, `Esc` close dialog (does not cancel a scan).

---

## 6. Settings

GSettings `io.github.sk_palani.Winnow`: window size/maximized; defaults for new scans (mode, similarity, min size, hidden, cross-fs, …). Named **Saved Sessions** live as JSON under `$XDG_DATA_HOME/winnow/sessions/` (folders, roles, excludes, options) — not only in GSettings. The last setup is also written to `$XDG_DATA_HOME/winnow/last-session.json` and restored on the next launch, so folders and scan options are still there without saving a name.

---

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
