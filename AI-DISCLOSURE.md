# AI Disclosure Log

Flathub requires submitters to disclose AI-generated code, documentation and packaging, identifying the affected parts and approximate extent. This file is that record. It is maintained as the project is built so the final disclosure is accurate.

- **AI agents** (Cursor etc.): append one row per task. Never edit or delete existing rows.
- **Human maintainer:** add a row whenever you substantially rewrite AI-generated code ("rewritten by hand"), and fill in the *Reviewed* column after you have read and understood the change.

Extent scale: **Generated** = written mostly by AI · **Assisted** = human-written with AI suggestions or fixes · **Rewritten** = AI output later rewritten by hand.

## Not AI-generated (by policy)
- Flatpak manifest (`build-aux/*.json`) and `cargo-sources.json`: written by the maintainer
- Flathub submission PR, commit messages and review replies: written by the maintainer
- UI designs in `docs/screens/`: produced with AI assistance during design exploration (see below)

## Log

| Date | Milestone | Files / area | What was done | Extent | Reviewed by human |
|---|---|---|---|---|---|
| 2026-12-07 | Design | `docs/HANDOFF.md`, `AGENTS.md`, `docs/screens/*` | Product spec, agent rules and SVG mockups drafted with Claude during design sessions | Generated (reviewed and directed by maintainer) | ☐ |
| 2026-12-07 | Setup | `README.md`, `.gitignore`, `.editorconfig` | Starter repository files drafted with Claude | Generated | ☐ |
| 2026-12-07 | Design | `docs/HANDOFF.md`, `docs/screens/make_screens.py`, `docs/screens/*.svg`, `docs/screens/dark/*.svg` | Revised the screen spec and regenerated the mockups from the design review: Trash copy and restore, hard links unavailable across disks, scan navigation, needs-review badges, similar-image grid and compare page, Smart Select fit, preferences without local AI, left-out-of-scan actions | Generated | ☐ |
| 2026-12-07 | Design | `docs/HANDOFF.md`, `docs/screens/make_screens.py`, `docs/screens/5-similar-images.svg`, `docs/screens/dark/5-similar-images.svg` | Added a pinned photo sort on the similar-images grid (best quality, largest file, most alike, newest, name). The kept photo stays first while the grid scrolls | Generated | ☐ |
| 2026-12-07 | Setup | `docs/DEVELOPMENT.md`, `scripts/check-dev-env.sh`, `README.md`, `.gitignore` | Developer setup guide, env check script, README build section, gitignore for Cargo/Meson/Flatpak outputs | Generated | ☐ |
| 2026-12-07 | Docs | `docs/SPEC.md`, `docs/ARCHITECTURE.md`, `docs/HANDOFF.md` (removed), `AGENTS.md`, `README.md`, `docs/DEVELOPMENT.md` | Renamed handoff into SPEC + ARCHITECTURE; shortened both; updated links | Generated | ☐ |
| 2026-12-07 | M0 | `Cargo.toml`, `crates/*`, `meson.build`, `data/*`, `.github/workflows/ci.yml`, `README.md`, `docs/DEVELOPMENT.md` | Minimal scaffold: core/cli stubs, Adw window, Meson install wiring, CI | Generated | ☐ |
| 2026-12-07 | M1 | `crates/replica-core/src/{config,model,events,walk,exact,scan,lib}.rs`, `crates/replica-cli/src/main.rs`, `crates/replica-core/Cargo.toml`, `crates/replica-cli/Cargo.toml` | Identical-files engine: exclude globs, jwalk prune, size→hardlink→xxh3→BLAKE3 funnel, ScanHandle pause/cancel, events; CLI `scan` JSON; tempfile safety tests | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-core/src/{selection,verify,journal,actions}.rs`, `crates/replica-gtk/src/{window,session,trash,util,main}.rs`, Cargo.toml deps | Identical-files UI: welcome/setup/scanning/results, GIO trash + Undo toast, same-disk hard-link confirm, JSONL journal; selection/verify/hard-link core helpers + tests | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/window.rs` | Fix Add Folders: welcome is the navigation root so setup is pushed only when opened | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-core/src/walk.rs`, `crates/replica-gtk/src/window.rs` | Allow Flatpak document-portal paths (`/run/user/<uid>/doc`) so the folder picker scan sees the same files as the CLI; show scan warnings | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-core/src/walk.rs`, `crates/replica-gtk/src/window.rs` | Also scan canonical `/run/flatpak/doc` paths (the sandbox rewrite of the folder picker). Page scrollbar sits on the window edge. Empty scans are not added to Recent Scans | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/{paths,trash,window}.rs`, `scripts/run-app.sh` | Trash: resolve document-portal paths to `$HOME/…`, GIO trash with XDG fallback; `GTK_USE_PORTAL=0` so the folder picker returns real home paths | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-core/src/selection.rs` | “Select all but kept” keeps the cleanest file name (not alphabetical first); Keep-folder still wins | Generated | ☐ |
| 2026-12-07 | M2 | `docs/SPEC.md`, `docs/ARCHITECTURE.md`, `docs/screens/*`, `crates/replica-core/src/sessions.rs`, `crates/replica-gtk/src/{session,window}.rs` | Saved Sessions: design + SessionStore JSON under XDG data; Welcome Open/Delete; Setup Save Session… | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/window.rs` | Fix Save Session RefCell double-borrow abort; compact welcome hero; hide empty recent rows | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/window.rs` | Move Start Scan into the setup header so toasts cannot cover it; drop Loaded toast | Generated | ☐ |
| 2026-12-07 | M2 | `scripts/run-app.sh`, `crates/replica-gtk/src/window.rs` | Fix Add Folders in Flatpak SDK: expose gvfsd, local GIO VFS; toast picker errors | Generated | ☐ |
| 2026-12-07 | M2 | `scripts/run-app.sh`, `crates/replica-gtk/src/window.rs` | Silence GVFS warning (`xdg-run/gvfs` + `org.gtk.vfs.*`); welcome Add Folders opens picker | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/{paths,window}.rs` | Stop collapsing portal “Downloads” picks onto `~/Downloads`; clearer already-added toast | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/{paths,util,window}.rs` | Resolve portal paths via `document-portal.host-path` xattr; results icons + sort dropdown | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/{preview,window}.rs` | Cross-group selection fix + Select/Clear all groups; fast Preview dialog (Space) | Generated | ☐ |
| 2026-12-07 | M2 | `crates/replica-gtk/src/window.rs` | Preview on double-click / button / Space — not single-click (avoids checkbox fights) | Generated | ☐ |
| 2026-12-07 | Docs | `docs/SPEC.md`, `docs/ARCHITECTURE.md`, `docs/DEVELOPMENT.md` | Matching folders (cheap post-identical fingerprint); milestones M6 folders / M7 Flathub | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-core/src/{bktree,image_hash,similar}.rs`, CLI `similar`, Cargo.toml | Similar-images core: dHash, BK-tree, group_similar; `replica similar` JSON | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/{window,session,similar_scan,main}.rs`, Cargo.toml | Similar-images UI: mode + threshold on setup, background hash/cluster, results sidebar + FlowBox grid, live slider regroup, trash + Undo | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-core/src/image_hash.rs`, `docs/ARCHITECTURE.md` | Switch perceptual hash Gradient→DoubleGradient so colour-grade-only pairs land in Very similar; regression test | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-core/src/{image_hash,similar}.rs`, `docs/ARCHITECTURE.md` | Dual hash (DoubleGradient + Mean confirm) and closest-pair clustering so colour grades group under Very similar and are not stolen by weak distractors | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-core/src/image_hash.rs`, `similar_scan.rs`, CLI, ARCHITECTURE | Fast similar decode: EXIF thumb / shrink ≤256px before hash; rayon parallel hashing | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-core/src/image_hash.rs`, ARCHITECTURE | Center 80% crop + max(dg,mean) distance so same-chrome screenshots are not Nearly identical | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/{thumbnails,window,main}.rs` | Similar results: scaled thumb tiles; Compare page with side-by-side wipe slider | Generated | ☐ |
| 2026-12-07 | M2/M5 | `sessions.rs`, `session.rs`, `window.rs` | Persist and restore scan mode + similarity threshold in Saved Sessions | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/{window,thumbnails}.rs` | Fix blank Compare: side-by-side paned + reliable scaled/GIO image load | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/{window,thumbnails}.rs` | Compare: DrawingArea overlay wipe with in-image drag handle; grid click picks compare partner (accent ring) separate from Trash ticks | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/{window,thumbnails}.rs` | Fix Compare load via gdk Texture (Pixbuf/glycin fails in Flatpak SDK); clearer action buttons + tile ticks; click picks compare + trash | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Compare wipe handle: dual-tone gray (dark rim + light core) so it stays visible on light photos | Generated | ☐ |
| 2026-12-07 | M5 | `sessions.rs`, `window.rs` | Always persist similarity threshold in Saved Sessions; New Scan defaults to Identical; session list shows tier | Generated | ☐ |
| 2026-12-07 | M5 | `similar.rs`, `window.rs` | Similar grid: change Kept via Keep this; Trash vs Compare distinct highlights; never select every copy; keep survives regroup | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Keep override via pin icon; Compare requires two Ctrl+clicked photos (independent of Trash ticks) | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Pin on every tile (accent = Kept); Compare hard-capped at 2 via plain click with toast if a third is attempted | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Compare by member index (not path); kill FlowBox focus rings mistaken for multi-select; pin moves Kept by index like a radio | Generated | ☐ |
| 2026-12-07 | M5 | `similar.rs`, `window.rs` | Keep as radio below tiles (index-based); Compare page shows Select for Trash on both sides | Generated | ☐ |
| 2026-12-07 | M5 | `similar.rs`, `window.rs` | Compare Trash ticks use member indexes so left/right checkboxes stay independent | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Compare: disabled Trash side labeled “Kept — cannot trash” with clearer tooltip | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Refresh similar grid when leaving Compare so Trash ticks from that page show on the group | Generated | ☐ |
| 2026-12-07 | M5 | `trash.rs`, `window.rs` | Similar Trash: re-stat, recover files moved up a folder, lenient partial trash, drop stale missing paths from UI | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Similar: “Select others in group” / “Clear group” for current group; cross-group select/clear moved to header menu | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | After trash empties similar groups: StatusPage (“All cleaned up”) with Home/New Scan; keep Similarity slider usable | Generated | ☐ |
| 2026-12-07 | M5 | `crates/replica-gtk/src/window.rs` | Cross-group Select/Clear moved from header ⋮ to bottom of similar sidebar | Generated | ☐ |
| 2026-12-07 | M2/M5 | `crates/replica-gtk/src/window.rs` | Identical results: cross-group Select/Clear under sidebar; group-scoped buttons on detail; empty StatusPage after cleanup | Generated | ☐ |
| 2026-12-08 | M2/M5 | `crates/replica-gtk/src/window.rs` | Full path tooltip on identical detail rows and similar photo tiles when display text is truncated | Generated | ☐ |
| 2026-12-08 | M5 | `image_hash.rs`, `lib.rs` | Similar match: per-tier longest-edge scale + aspect gate in `within_radius` (anti false-positive; no re-hash) | Generated | ☐ |
| 2026-12-08 | M2 | `group_item.rs`, `window.rs`, `util.rs` | Identical results sidebar: virtualised ListView + ListStore; cheap extension icons; in-place subtitle updates | Generated | ☐ |
| 2026-12-08 | M2 | `preview.rs`, `window.rs` | Identical detail: per-row path tooltip; folder button; right-click Preview / Open containing folder / Copy path | Generated | ☐ |
| 2026-12-08 | M4 | `cache.rs`, `exact.rs`, `scan.rs`, `lib.rs`, Cargo.toml | SQLite hash cache (`hashes.db`) keyed by `(dev,ino,size,mtime_ns)`; head/tail/full lookups; batch flush + 90-day prune; warm-rescan tempfile tests | Generated | ☐ |
| 2026-12-08 | M7 | `actions.rs`, `journal.rs`, `lib.rs`, `window.rs` | Move to a Folder: recreate absolute path under dest; re-stat/re-verify; rename or copy+remove; Results ActionRow + picker + confirm; journal `Move` | Generated | ☐ |
| 2026-12-08 | M7 | `crates/replica-gtk/src/window.rs` | Similar Images: Move to a Folder ActionRow (Instead of Trash), picker/confirm, re-stat relocate, journal + results refresh | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Similar tiles: defer Compare toggle past double-click interval so double-click Preview works | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Compare page: prominent filename + full path + dims; click identity to Preview | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Compare wipe: invert white/gray handle colors; fixed square knob for a true circle | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Compare viewport: rounded corners + left/top shadow; soft shadow on wipe/slider | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Compare: single-tone wipe; cast shadow right-only; inset top/left viewport shadows match wipe | Generated | ☐ |
| 2026-12-08 | M5 | `crates/replica-gtk/src/window.rs` | Similar tile click: in-place selection chrome (no thumbnail reload / full grid rebuild) | Generated | ☐ |
| 2026-12-08 | M7 | `actions.rs`, `lib.rs`, `window.rs` | Move-to-Folder: relative paths when dest is under shared scan root; full absolute recreate for USB/cross-root | Generated | ☐ |
| 2026-12-08 | Rename | crates `winnow-*`, data `io.github.sk_palani.Winnow.*`, meson, docs, screens, scripts, AGENTS/README/SPEC | Product rename Replica → Winnow (crates, app id, XDG paths, UI strings). Flatpak manifest left for human | Generated | ☐ |
| 2026-12-08 | Rename | `Cargo.toml`, metainfo, `docs/SPEC.md`; GitHub remote | Repo renamed to `sk-palani/winnow`; URLs and `origin` updated | Generated | ☐ |
| 2026-12-08 | Identity | `data/icons/hicolor/**`, `data/meson.build`, metainfo, `application.rs`, `window.rs`, README, SPEC | Install the basket app icon and symbolic icon from `resources/`; welcome mark, brand line, Flathub banner colours | Generated | ☐ |
| 2026-12-08 | M5 | `bktree.rs`, `image_hash.rs`, `similar.rs`, `similar_scan.rs`, `window.rs`, `session.rs`, ARCHITECTURE, README | Similar slider gains Identical before Nearly identical: same picture, size or colour only; that pair stays grouped at looser stops | Generated | ☐ |
| 2026-12-08 | M5 experiment | `compare_diff.rs`, `window.rs`, `main.rs` | Compare: optional accent tint on pixels that differ; checkbox restores the plain wipe | Generated | ☐ |
| 2026-12-08 | M5 | `compare_view.rs`, `window.rs`, `main.rs` | Compare: zoom, Fit, 100% actual size, scroll-zoom, and pan by drag or arrow keys so a crop can be scanned | Generated | ☐ |
| 2026-12-08 | M5 experiment | `compare_diff.rs`, `window.rs` | Compare outline instead of a solid tint; press-and-hold hides the outline so the photo shows through | Generated | ☐ |
| 2026-12-08 | M5 experiment | `compare_diff.rs`, `window.rs` | Diff stroke is translucent amber; Outline differences is a centered pill toggle | Generated | ☐ |
| 2026-12-08 | M5 experiment | `window.rs` | Outline differences pill sits on the zoom-control row | Generated | ☐ |
| 2026-12-08 | M2 | `sessions.rs`, `session.rs`, `window.rs`, `lib.rs`, SPEC, ARCHITECTURE | Restore the last folders, roles, excludes and scan options on startup; Welcome shows Continue when a previous setup exists | Generated | ☐ |
| 2026-12-08 | Docs | `README.md`, `docs/DEVELOPMENT.md`, `docs/SPEC.md`, `docs/screens/*`, `docs/screens/png/*` | README status matches the built app; welcome mockup shows Continue; regenerated light/dark SVG and PNG screens | Generated | ☐ |
| 2026-12-08 | M2 | `scan_progress.rs`, `window.rs`, `main.rs`, `events.rs` | Progress page matches screen 3: ring, named stages, live stats, header Pause/Cancel, Left Out details | Generated | ☐ |
| 2026-12-08 | Docs | `README.md` | Compared-to-other-apps section: Czkawka/Krokiet, dupeGuru, rmlint, CLI tools; Winnow differentiator (GNOME + safety/keep decisions) | Generated | ☐ |
| 2026-12-08 | Docs | `README.md` | Algorithm comparison vs Czkawka: identical-file funnel and similar-image hashing; notes Winnow is comparable for those two jobs | Generated | ☐ |

## Summary for the Flathub PR (fill in before submitting)
> Approximate share of AI-generated code: __%. Affected areas: __. Everything was reviewed and tested by the maintainer. The manifest and this submission were written by hand.
