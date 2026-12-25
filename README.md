# Winnow

![Winnow icon](data/icons/hicolor/scalable/apps/io.github.sk_palani.Winnow.svg)

**Keep the grain, lose the chaff.** Find and clean up duplicate files and similar photos.

Winnow is a GNOME app (GTK 4 + libadwaita, written in Rust) that scans your folders and drives for identical files and look-alike photos, helps you decide which copy to keep, and cleans up safely. Files go to the Trash with Undo, never deleted permanently. It also keeps an offline **disk catalog**: what is on each of your drives, how healthy they are, and where copies live, searchable even when a disk is on the shelf.

> **Status:** usable early build. Identical files and similar photos are in the tree (CLI + GTK). Smart Select polish, matching folders, and Flathub packaging are still ahead — see [`docs/SPEC.md`](docs/SPEC.md) §8.

![Home screen](docs/screens/png/0-home.png)

## Features

- **Disk catalog** (offline shadows of your drives): add a disk once, then search, browse and compare it with the disk unplugged. Resync reads only new and changed files (or only folders whose date changed), Rescan re-reads one folder, SMART health and Verify check the drive, and fingerprints find copies across disks. A few hundred bytes per file on disk
- **Browse a disk from the catalog**: sort, search inside a folder, and one-click lists such as Large Files, Dense Folders, Duplicates and Encrypted Folders
- **Scan several folders and drives at once**, with exclude patterns (`**/node_modules`, `*.tmp`, …) that skip matching folders entirely
- **Identical files**: a fast funnel (size → first/last 4 KB → full BLAKE3 hash), so most files are never fully read
- **Similar images** with a live similarity slider ("Identical" → "Loosely similar"), grid review, and wipe compare with zoom and pan
- **Last setup restored** on launch (folders, roles, excludes, mode); named **Saved Sessions** for setups you reuse
- **Folder roles** (Keep / Normal / Clean up) so protected trees are never selected for Trash
- **Safe by design**: at least one copy is always kept, files are re-checked before every action, and Move to Trash comes with Undo
- Native GNOME look in light and dark styles, following your system accent colour

## Compared to other apps

There are already good free tools for finding duplicates. Winnow is not trying to replace every one of them — it is a **GNOME-first** app for the “which copy do I keep?” problem, with safety rules baked in.

| App | What it is | Next to Winnow |
|---|---|---|
| **[Czkawka](https://github.com/qarmin/czkawka)** (and **Krokiet**) | Popular Rust multitool: identical files, similar images/videos/music, empty folders, temp files, big files, broken links, and more. Cross-platform; the active GUI is Krokiet (Slint). The older GTK UI stopped at 12.0. | **Broader cleanup suite.** Winnow is narrower on purpose: identical files and similar photos only, as a native **GTK 4 + libadwaita** GNOME app. Differentiator: **safety and keep decisions** — Trash with Undo (never permanent delete by default), folder roles (Keep / Normal / Clean up), Smart Select with a visible reason for every kept copy, at least one survivor per group, re-check before action, and a journal so Recent Scans can restore. |
| [dupeGuru](https://github.com/arsenetar/dupeguru) | Cross-platform Qt app with strong fuzzy matching for pictures, music, and documents. | Closer to Winnow’s “similar media” idea, but not a GNOME/libadwaita citizen and less focused on Keep-folder / explain-the-keep workflows. |
| [rmlint](https://github.com/sahib/rmlint) | Fast CLI that writes a reviewable shell script instead of deleting itself. | Best when you want a plan you audit on a server. Winnow is interactive desktop review with Trash + Undo. |
| [fclones](https://github.com/pkolaczk/fclones) / [fdupes](https://github.com/adrianlopezroche/fdupes) | Fast CLI duplicate finders. | Great for scripts and terminals. Winnow is the guided GUI path. |

**In short:** use **Czkawka/Krokiet** when you want one app that hunts many kinds of disk clutter. Use **Winnow** when you live in GNOME and care most about **safe, explainable choices** between duplicate files and look-alike photos.

### Scan algorithms (vs Czkawka)

For **identical files** and **similar images**, Winnow is in the same family as Czkawka — same overall approach, not a novel hash scheme.

| | Czkawka (hash / similar-images tools) | Winnow |
|---|---|---|
| **Identical files** | Size group → prehash first+last 4 KB → full hash (default **BLAKE3**; also XXH3, CRC32). Name/size-only modes exist. | Size group → collapse hard links → **xxh3-128** head 4 KB → xxh3-128 tail 4 KB → full **BLAKE3**. Pair shortcut: two candidates stream-compare without a full digest. |
| **Hard links** | Treated depending on mode/options | Same `(dev, ino)` collapsed so hard links are **not** reported as duplicates |
| **Hash cache** | Optional prehash/full-hash cache by size thresholds | SQLite cache keyed by `(dev, ino, size, mtime)` |
| **Similar images** | One configurable perceptual hash (Mean / Gradient / DoubleGradient / …), hash size 8–64, BK-tree, Hamming `max_difference`; optional mirror/rotate invariance | Fixed dual hash: **DoubleGradient + Mean** over a **center 80% crop**, distance = `max(dg, mean)`, BK-tree; slider tiers Identical→Loosely similar; dimension gates (scale/aspect) |
| **Coverage** | Also empty dirs, temp files, similar video/music, broken links, … | Identical files + similar photos only |

**Verdict:** yes — for those two jobs Winnow is **algorithmically comparable** to Czkawka (size funnel + BLAKE3; perceptual hash + BK-tree). Differences are in the details (hard-link collapse, dual-hash + centre crop, pair stream-compare, fixed tiers vs many knobs) and in product focus (GNOME safety/keep UX vs multipurpose cleanup). Czkawka remains ahead on breadth, maturity, and knobs; Winnow is not inventing a different science of duplicates.

## Screens

| | |
|---|---|
| ![Home](docs/screens/png/0-home.png) | ![Browse a disk](docs/screens/png/17-disk-browse.png) |
| ![Results](docs/screens/png/4-results.png) | ![Similar images](docs/screens/png/5-similar-images.png) |
| ![Scan setup](docs/screens/png/2-scan-setup.png) | ![Dark style](docs/screens/png/dark/0-home.png) |

Editable SVGs (light and dark) live in [`docs/screens/`](docs/screens/). Regenerate with `python3 docs/screens/make_screens.py` and `--dark`.

## Documentation

- [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md): developer setup (Rust, GTK, Meson, Flatpak SDK)
- [`docs/SPEC.md`](docs/SPEC.md): product behaviour, safety, screens, milestones
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md): crates, engine, events, cache
- [`AGENTS.md`](AGENTS.md): rules for AI coding assistants
- [`AI-DISCLOSURE.md`](AI-DISCLOSURE.md): AI-assisted work log (required for Flathub)

## Building

See [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) for packages. Quick start:

```sh
rustup default stable
rustup component add rustfmt clippy
./scripts/check-dev-env.sh

cargo test --workspace
cargo run -p winnow-cli -- version
./scripts/run-app.sh
```

With Meson (needs GTK packages):

```sh
meson setup _build && meson compile -C _build
```

Flatpak (human-written manifest):

```sh
# requires org.flatpak.Builder and the GNOME 50 SDK
flatpak run org.flatpak.Builder --user --install --force-clean --disable-rofiles-fuse \
  _flatpak build-aux/io.github.sk_palani.Winnow.json
flatpak run io.github.sk_palani.Winnow
```

## Licence

Winnow is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
