# Developer setup

How to get a machine ready to build Winnow. Product: [`SPEC.md`](SPEC.md). Structure: [`ARCHITECTURE.md`](ARCHITECTURE.md). Milestones start at **M0**.

## What you need

| Tool | Why |
|---|---|
| Rust stable (`rustc`, `cargo`, `rustfmt`, `clippy`) | Language and workspace checks |
| Meson + Ninja | Install layout, GResources, translations |
| GTK 4 + libadwaita (≥ 1.7) development packages | The GNOME UI |
| `blueprint-compiler` | Compiles `.blp` UI files |
| `pkg-config`, `gettext`, `desktop-file-utils` | Build and install metadata |
| Optional: `flatpak-builder`, `appstream-util` | Flatpak builds and metainfo checks |
| Optional: `libturbojpeg` / `libjpeg-turbo` headers | Faster JPEG decode for similar images |

`winnow-core` (the engine) has no GTK dependency. You can develop and test it with only Rust installed.

## 1. Rust

Install [rustup](https://rustup.rs/) if you do not have it, then:

```sh
rustup default stable
rustup component add rustfmt clippy
rustc --version   # expect a recent stable
cargo --version
```

## 2. System packages (native / host build)

### Fedora / RHEL

```sh
sudo dnf install meson ninja-build gcc gcc-c++ clang pkgconf-pkg-config \
  gtk4-devel libadwaita-devel blueprint-compiler glib2-devel gettext \
  desktop-file-utils libappstream-glib turbojpeg-devel flatpak-builder
```

### Debian / Ubuntu

```sh
sudo apt update
sudo apt install meson ninja-build build-essential pkg-config clang \
  libgtk-4-dev libadwaita-1-dev blueprint-compiler libglib2.0-dev libsecret-1-dev gettext \
  desktop-file-utils appstream-util libturbojpeg0-dev flatpak-builder
```

On older Ubuntu releases, install `blueprint-compiler` from the distro if available, or from [source](https://gitlab.gnome.org/jwestman/blueprint-compiler).

### Arch

```sh
sudo pacman -S meson ninja base-devel pkgconf gtk4 libadwaita \
  blueprint-compiler glib2 gettext desktop-file-utils appstream-glib \
  libjpeg-turbo flatpak-builder
```

## 3. Check the environment

From the repository root:

```sh
./scripts/check-dev-env.sh
```

The script reports what is installed. It exits non-zero only when Rust is missing (required for any work). GTK/Meson are reported as optional until the UI crates exist.

## 4. Build and test (once M0 exists)

After the Cargo workspace and Meson project are in place:

```sh
# Engine and CLI (no GTK required for winnow-core alone)
cargo fmt --all
cargo clippy --workspace -- -D warnings
cargo test --workspace

# Headless scan (when winnow-cli exists)
cargo run -p winnow-cli -- scan ~/some/dir --exclude '**/node_modules'

# GTK app via Meson
meson setup _build
meson compile -C _build
meson test -C _build
# or: cargo run -p winnow-gtk
```

Do not run destructive actions on real files during development. Use temp trees (`tempfile`).

## 5. Flatpak SDK (optional)

Useful when you do not want GTK packages on the host, or when matching the Flathub runtime.

```sh
flatpak install -y flathub \
  org.gnome.Sdk//50 \
  org.gnome.Platform//50 \
  org.freedesktop.Sdk.Extension.rust-stable//25.08
```

The Flatpak **manifest** (`build-aux/*.json`) is written by the maintainer, not by AI tools. When it exists:

```sh
flatpak-builder --user --install --force-clean _flatpak \
  build-aux/io.github.sk_palani.Winnow.json
```

## 6. Editor tips

- **rust-analyzer** for the workspace
- **Blueprint** syntax: [Workbench](https://apps.gnome.org/Workbench/) or the Blueprint VS Code extension
- Follow [`AGENTS.md`](../AGENTS.md) if an AI assistant is editing the tree
- Log AI-assisted work in [`AI-DISCLOSURE.md`](../AI-DISCLOSURE.md)

## 7. Regenerating screen mockups

Design SVGs are generated, not hand-edited:

```sh
cd docs/screens
python3 make_screens.py          # light
python3 make_screens.py --dark   # dark → docs/screens/dark/
```

Optional PNG renders (needs `rsvg-convert` or CairoSVG):

```sh
mkdir -p png/dark
# with librsvg:
for f in *.svg; do rsvg-convert "$f" -o "png/${f%.svg}.png"; done
for f in dark/*.svg; do rsvg-convert "$f" -o "png/dark/$(basename "${f%.svg}.png")"; done
```

## Current status

Identical files (**M0–M2**) and similar images (**M5**) are in the tree: welcome → setup → scan → results / grid / compare, Trash + Undo, journal, Saved Sessions, and last-setup restore on launch.

Still ahead: Smart Select polish (**M3**), live-scan streaming (**M4**), matching folders (**M6**), Flathub extras (**M7**).

```sh
cargo test -p winnow-core -p winnow-cli
cargo run -p winnow-cli -- scan ~/some/dir --pretty
./scripts/run-app.sh          # host GTK, or Flatpak SDK fallback
```

`./scripts/run-app.sh` grants `--filesystem=home` and `--filesystem=xdg-run/gvfsd` so the folder picker works inside the GNOME SDK. Saved setups live in `~/.local/share/winnow/sessions/`; the previous folders and options are restored from `~/.local/share/winnow/last-session.json`.

## Optional features

`elevated` (on by default in `winnow-cli` and `winnow-gtk`) adds the "administrator access" sync: `winnow elevated-scan` run through `pkexec`. It is meant for personal builds. To build without it, for example for a Flatpak/Flathub submission:

```sh
cargo build --workspace --no-default-features
```

To remove it from the source for good, delete `crates/winnow-cli/src/elevated.rs`, `crates/winnow-cli/tests/elevated.rs`, `crates/winnow-gtk/src/elevated.rs`, the `#[cfg(feature = "elevated")]` blocks in `crates/winnow-gtk/src/catalog_ui.rs` and `catalog_ui/browse.rs`, the `ElevatedScan` command in `winnow-cli/src/main.rs`, and the `[features]` tables and `libc` dependency.

## Making a release

1. Bump the version in `Cargo.toml` (then `cargo check` for `Cargo.lock`), `meson.build` and `packaging/arch/PKGBUILD`, and add a `<release>` entry with its notes at the top of the list in `data/io.github.sk_palani.Winnow.metainfo.xml.in`. The `release notes` CI job fails if the current version has no entry.
2. Merge that, then tag it: `git tag -a v0.2.0 -m "Winnow 0.2.0" && git push origin v0.2.0`.
3. The **Release** workflow checks the three versions agree with the tag, builds the Flatpak bundle, and creates a **draft** GitHub release. Its notes are written from the metainfo entry (`scripts/release-notes.py`), with install steps, the bundle's SHA-256 and a link to the changes since the previous tag.
4. Check the draft, then publish it. For the AUR, run `updpkgsums` once the tag exists.

Try the notes locally: `python3 scripts/release-notes.py 0.2.0 --repo sk-palani/winnow --prev v0.1.1`.
