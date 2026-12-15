# Handoff — milestone 9

Written 2026-12-15 at the start of `dev-milestone9` (branched from `main` at `9095af6`,
the squash-merge of PR #2 `dev-milestone8`). Read this first, then `AGENTS.md`,
`CLAUDE.md` (untracked, local), `docs/SPEC.md` and `docs/ARCHITECTURE.md`.

## What the project is
Winnow: GNOME duplicate-file and similar-photo cleaner (Rust, GTK 4, libadwaita), aimed at
Flathub. Beyond the cleaner, the user is building an offline **catalog of "disk shadows"**:
what is on each loose hard disk, its health, and (later) where duplicate copies live, so
every important folder has two copies on two physical disks. A NAS comes later.

## Hard rules (do not break)
- Never create or edit `build-aux/*.json|yml` or `cargo-sources.json`; describe needed changes in the reply.
- Never write Flathub PR text or review replies. (Ordinary project PRs are fine.)
- No commits unless the user asks. The user has asked each time so far; they set the count and the branch.
- After every task append one row to `AI-DISCLOSURE.md` (never edit old rows; insert before `## Summary for the Flathub PR`).
- Safety: no permanent delete; tests use `tempfile` only; no `unwrap`/`expect` on non-test filesystem paths; `// DECISION:` comments for safer choices.
- After each change: `cargo fmt --all && cargo clippy --workspace -- -D warnings && cargo test --workspace`.
- UI: no hard-coded colours; one suggested and one destructive action per view; icon-only buttons need tooltip + accessible label; no blocking work on the main thread.
- Privacy: the user's email is private; never send it to outside services. Never modify the user's real catalog (`~/.local/share/winnow/catalog.db`, about 6.7 GB, 14 disks, 7M files). Read it only with `sqlite3 -readonly`. Do not touch their keyring; do not kill their processes.
- The elevated (pkexec) helper must stay read-only. Passwords go only to stdin, never to args, env, logs or the catalog.

## State of `main`
- Core: duplicate funnel (size, head, tail, full BLAKE3) with an SQLite hash cache; similar images (BK-tree); journal; sessions; catalog engine (`catalog.rs`, `catalog_scan.rs`), SMART health + verify, encrypted-folder unlock, `detect.rs` (lsblk filesystems, `plan_mount`).
- GTK: all pages are built in Rust code (no Blueprint files exist). `window.rs` (about 5k lines) holds the cleaner pages; `catalog_ui.rs` + `catalog_ui/{browse,filters,picker,queue,scan_view}.rs` hold the Disks UI. Search it by function name.
- Milestones (SPEC §8): M0 to M2 done; M3 Smart Select not started; M4 partial; M5 similar images mostly working; M6 matching folders not started; M7 extras / Flathub not started. The disk catalog work is outside that table; call it "M8" in the disclosure rows.

## Recent behaviour worth knowing
- Disks page loads in two steps (`read_disks` quick, `read_detail` per disk streamed); plugged-in disks are in their own section. `ctx.disks` lists plugged first, then shelved.
- Search: `SearchFilter` + `Catalog::search_cancellable`; types-only searches are still slow (about 14 s on the real catalog) because there is no stored extension column.
- `ScanEvent::Progress` has `pass`/`passes`; `Reading` reports big-file byte progress.
- Undo Trash searches the home Trash and `<disk>/.Trash-<uid>`; the groups snapshot lives in `Session::undo_groups`.
- Window size is saved in `$XDG_STATE_HOME/winnow/window.json` (`window_state.rs`). The `window-*` GSettings keys are unused.
- `with_mount` uses `plan_mount`: a catalogued disk that is not plugged in gives a toast, never a folder picker.

## Known gaps and ideas (not started)
1. Stored file-extension column + index with a background backfill, for fast types-only search.
2. Pre-trash verification still re-reads files in full. Using cached fingerprints would be faster; it is a safety trade-off, so ask the user first.
3. The "Grouping results" step keeps a spinning icon after "Done".
4. The "Checking contents" row counter restarts per pass (could show "Pass 2 of 3").
5. Filters panel is only on the Disks page, not in per-disk Browse search.
6. Wireframes (`docs/screens/make_screens.py`) predate the filters panel, the Plugged In section and the new scan page. Regenerate, never hand-edit SVGs.
7. The replication engine ("step 3": keep two copies of important folders on two disks) is designed but **not built**.
8. No UI tests: `catalog_ui.rs` and `window.rs` have none. Extract decisions into `winnow-core` and test them there (as `plan_mount` was); consider a few widget smoke tests under `xvfb-run` (needs a CI change).
9. Flatpak notes for the human: no `pkexec` in the sandbox, host tools (`lsblk`, `smartctl`) need a plan, the keyring needs `--talk-name=org.freedesktop.secrets`, and `cargo-sources.json` may need regenerating.
10. `Cargo.lock` was first committed with the UI dependencies already listed in the engine commit; irrelevant now that history is squashed on main.

## Working with the user
- They send screenshots of the running app and short bug reports; they rebuild with `./scripts/run-app.sh` and sometimes run an old binary. If a fix "did not work", check the build first.
- They prefer a recommendation over a menu of options, and plain-language replies.
- They commit in a small number of commits when asked; branch names cannot start with `dev/` (a branch called `dev` exists).
- Untracked and deliberately uncommitted: `.junie/`, `CLAUDE.md`.

## Gotchas
- SQLite: write transactions use `IMMEDIATE`; open with `Catalog::open` (retries on busy).
- `rustfmt.toml` uses nightly options; stable prints harmless warnings.
- `cargo clippy --all-targets` has old warnings in test code; CI runs plain `cargo clippy --workspace -- -D warnings`.
- GTK `NavigationView::find_page` finds registered pages, not pages on the stack.
- GIO trash on an external disk goes to that disk's `.Trash-<uid>`, with `Path=` relative to the disk root.
