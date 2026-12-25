project(
  'winnow',
  version: '0.2.0',
  meson_version: '>= 1.2.0',
  license: 'GPL-3.0-or-later',
  default_options: [
    'warning_level=2',
  ],
)

gnome = import('gnome')

dependency('glib-2.0', version: '>= 2.80')
dependency('gtk4', version: '>= 4.14')
dependency('libadwaita-1', version: '>= 1.7')

find_program('cargo', required: true)

prefix = get_option('prefix')
bindir = prefix / get_option('bindir')
datadir = prefix / get_option('datadir')

subdir('data')
subdir('crates/winnow-gtk')

gnome.post_install(
  gtk_update_icon_cache: true,
  update_desktop_database: true,
  glib_compile_schemas: true,
)
