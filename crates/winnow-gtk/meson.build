cargo_home = meson.project_build_root() / 'cargo-home'
cargo_target = meson.project_build_root() / 'cargo-target'
manifest = meson.project_source_root() / 'Cargo.toml'

if get_option('buildtype') == 'release' or get_option('buildtype') == 'plain'
  cargo_profile = 'release'
  cargo_flags = '--release'
else
  cargo_profile = 'debug'
  cargo_flags = ''
endif

# The administrator scan runs `pkexec`, which a sandbox cannot do: it is off unless
# asked for (-Dadmin_scan=enabled). `cargo run` in a checkout still has it by default.
if get_option('admin_scan').enabled()
  cargo_flags += ' --features elevated'
else
  cargo_flags += ' --no-default-features'
endif
if get_option('offline')
  cargo_flags += ' --offline --locked'
endif

# A CARGO_HOME set by the packager (vendored crates) wins over our own directory.
build_script = '''
set -euo pipefail
export CARGO_HOME="${CARGO_HOME:-@0@}"
cargo build --package winnow-gtk --manifest-path "@1@" --target-dir "@2@" @3@
cp "@2@/@4@/winnow-gtk" "$1"
'''.format(cargo_home, manifest, cargo_target, cargo_flags, cargo_profile)

custom_target(
  'winnow-gtk-bin',
  build_by_default: true,
  build_always_stale: true,
  output: 'winnow-gtk',
  console: true,
  install: true,
  install_dir: bindir,
  command: [
    find_program('bash'),
    '-c',
    build_script,
    '--',
    '@OUTPUT@',
  ],
)
