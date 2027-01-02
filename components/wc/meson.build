project(
  'tessel-wc',
  'c',
  version: '0.20.2',
  license: 'GPL-2.0-only',
  meson_version: '>=0.59.0',
  default_options: [
    'c_std=c11',
    'warning_level=2',
  ],
)

add_project_arguments(
  [
    '-DWLR_USE_UNSTABLE',
  ],
  language: 'c',
)

cc = meson.get_compiler('c')

add_project_arguments(cc.get_supported_arguments([
  '-Wundef',
  '-Wlogical-op',
  '-Wmissing-include-dirs',
  '-Wold-style-definition',
  '-Wpointer-arith',
  '-Winit-self',
  '-Wstrict-prototypes',
  '-Wimplicit-fallthrough=2',
  '-Wendif-labels',
  '-Wstrict-aliasing=2',
  '-Woverflow',
  '-Wmissing-prototypes',
  '-Walloca',
  '-Wunused-macros',
  '-Wshadow',

  '-Wno-unused-parameter',
  '-Wno-expansion-to-defined',
]), language: 'c')

version='"@0@"'.format(meson.project_version())
git = find_program('git', native: true, required: false)
if git.found()
  git_commit = run_command([git, 'describe', '--dirty'], check: false)
  if git_commit.returncode() == 0
    version = '"@0@"'.format(git_commit.stdout().strip())
  endif
endif
add_project_arguments('-DLABWC_VERSION=@0@'.format(version), language: 'c')

wlroots = dependency(
  'wlroots-0.20',
  default_options: ['default_library=static', 'examples=false'],
  version: ['>=0.20.1', '<0.21.0'],
)

wlroots_has_xwayland = wlroots.get_variable('have_xwayland') == 'true'
have_libsfdo = not get_option('icon').disabled()

wayland_server = dependency('wayland-server', version: '>=1.22.90')
wayland_protos = dependency('wayland-protocols', version: '>=1.39')
xkbcommon = dependency('xkbcommon')
xcb = dependency('xcb', required: get_option('xwayland'))
xcb_ewmh = dependency('xcb-ewmh', required: get_option('xwayland'))
xcb_icccm = dependency('xcb-icccm', required: get_option('xwayland'))
drm_full = dependency('libdrm', required: wlroots.get_variable('have_drm_backend') == 'true')
drm = drm_full.partial_dependency(compile_args: true, includes: true)
xml2 = dependency('libxml-2.0')
glib = dependency('glib-2.0')
lcms2 = dependency('lcms2')
cairo = dependency('cairo')
pangocairo = dependency('pangocairo')
input = dependency('libinput', version: '>=1.26', required: wlroots.get_variable('have_libinput_backend') == 'true')
pixman = dependency('pixman-1')
math = cc.find_library('m')
png = dependency('libpng')
svg = dependency('librsvg-2.0', version: '>=2.46', required: false)
sfdo_basedir = dependency(
  'libsfdo-basedir',
  default_options: ['default_library=static', 'examples=false', 'tests=false'],
  version: '>=0.1.3',
  required: have_libsfdo,
)
sfdo_desktop = dependency(
  'libsfdo-desktop',
  default_options: ['default_library=static', 'examples=false', 'tests=false'],
  version: '>=0.1.3',
  required: have_libsfdo,
)
sfdo_icon = dependency(
  'libsfdo-icon',
  default_options: ['default_library=static', 'examples=false', 'tests=false'],
  version: '>=0.1.3',
  required: have_libsfdo,
)

xwayland = dependency(
  'xwayland',
  version: '>=21.1.9',
  required: get_option('xwayland'),
)

if get_option('xwayland').enabled() and not wlroots_has_xwayland
	error('no wlroots Xwayland support')
endif
if get_option('xwayland').disabled()
	have_xwayland = false
elif not xwayland.found()
	warning('disabling xwayland, requires version >= 21.1.9')
	have_xwayland = false
elif xcb.found() and wlroots_has_xwayland
	have_xwayland = true
else
	have_xwayland = false
endif
conf_data = configuration_data()
conf_data.set10('HAVE_XWAYLAND', have_xwayland)

# XTEST input of X11 clients through the compositor (xwayland-eis.c)
if have_xwayland
  libeis = dependency('libeis-1.0', version: '>=1.0.0',
    required: get_option('xwayland-eis'))
else
  libeis = dependency('', required: false)
endif
have_libeis = have_xwayland and libeis.found()
conf_data.set10('HAVE_LIBEIS', have_libeis)

if get_option('svg').disabled()
  have_rsvg = false
else
  have_rsvg = svg.found()
endif
conf_data.set10('HAVE_RSVG', have_rsvg)

conf_data.set10('HAVE_LIBSFDO', have_libsfdo)

foreach sym : ['LIBINPUT_CONFIG_DRAG_LOCK_ENABLED_STICKY', 'LIBINPUT_CONFIG_3FG_DRAG_ENABLED_3FG']
  has_sym = input.type_name() != 'internal' \
              and cc.has_header_symbol('libinput.h', sym, dependencies: input)
	conf_data.set10('HAVE_' + sym, has_sym)
endforeach

if get_option('static_analyzer').enabled()
  add_project_arguments(['-fanalyzer'], language: 'c')
endif

link_args = []
if get_option('sections').enabled()
  add_project_arguments(['-ffunction-sections'], language: 'c')
  link_args += [
    '-Wl,--gc-sections',
    '-Wl,--print-gc-sections',
  ]
endif

msgfmt = find_program('msgfmt', required: get_option('nls'))
if msgfmt.found()
  source_root = meson.current_source_dir()
  conf_data.set('HAVE_NLS', 1)
  subdir('po')
else
  conf_data.set('HAVE_NLS', 0)
endif

labwc_inc = include_directories('include')

subdir('protocols')

labwc_deps = [
  server_protos,
  wayland_server,
  wlroots,
  xkbcommon,
	xcb_ewmh,
  xcb_icccm,
  xml2,
  glib,
  lcms2,
  cairo,
  drm,
  pangocairo,
  input,
  pixman,
  math,
  png,
]
if have_libeis
  labwc_deps += [
    libeis,
  ]
endif
if have_rsvg
  labwc_deps += [
    svg,
  ]
endif
if have_libsfdo
  labwc_deps += [
    sfdo_basedir,
    sfdo_desktop,
    sfdo_icon,
  ]
endif

subdir('include')
subdir('src')
subdir('docs')
subdir('clients')

dep_cmocka = dependency('cmocka', required: get_option('test'))
if dep_cmocka.found()
  subdir('t')
endif

labwc_exe = executable(
  meson.project_name(),
  labwc_sources,
  include_directories: [labwc_inc],
  dependencies: labwc_deps,
  install: true,
  link_args: link_args,
)

if dep_cmocka.found() and have_xtest_test
  test('xwayland-xtest', xtest_run,
    args: [labwc_exe, xtest_wl_input_log, xtest_send],
    is_parallel: false, timeout: 90)
  test('xwayland-xtest-keybind', xtest_keybind_run,
    args: [labwc_exe, xtest_wl_input_log, xtest_send],
    is_parallel: false, timeout: 120)
  test('held-keys', held_keys_run,
    args: [labwc_exe, held_keys],
    is_parallel: false, timeout: 120)
  # A layer surface with the keyboard whose client hangs (issue #128).
  test('hung-layer', hung_layer_run,
    args: [labwc_exe, xtest_wl_input_log, xtest_send, hung_layer_client],
    is_parallel: false, timeout: 120)
  # Layer surfaces configured again only for a new size (issue #128).
  test('layer-configure', layer_configure_run,
    args: [labwc_exe, layer_configure_client],
    is_parallel: false, timeout: 120)
  # A bound key whose release never comes (issue #128).
  test('stuck-repeat', stuck_repeat_run,
    args: [labwc_exe, xtest_send],
    is_parallel: false, timeout: 120)
  if have_mirror_test
    test('global-shortcuts', global_shortcuts_run,
      args: [labwc_exe, xtest_wl_input_log, xtest_send, global_shortcuts_client, mirror_client],
      is_parallel: false, timeout: 200)
  endif
endif

if dep_cmocka.found() and have_send_output_test
  test('send-window-output', send_output_run,
    args: [labwc_exe, send_output_window],
    is_parallel: false, timeout: 120)
endif

if dep_cmocka.found() and have_icon_test
  test('window-icon', icon_run,
    args: [labwc_exe, icon_window],
    is_parallel: false, timeout: 120)
endif

# The control socket request "modifiers" (wtype holds keys). See t/modifiers/run.sh.
if dep_cmocka.found()
  test('modifiers', find_program('t/modifiers/run.sh'),
    args: [labwc_exe],
    is_parallel: false, timeout: 90)
endif

# A screen stays on when the last one is unplugged (wtype, wlr-randr). See
# t/last-output/run.sh.
if dep_cmocka.found()
  test('last-output', find_program('t/last-output/run.sh'),
    args: [labwc_exe],
    is_parallel: false, timeout: 120)
endif

# An output mirrors another (wtype, wlr-randr, wlopm). See t/mirror/run.sh.
if dep_cmocka.found() and have_mirror_test
  test('mirror-output', mirror_run,
    args: [labwc_exe, mirror_client],
    is_parallel: false, timeout: 180)
endif

# A direct scan-out commit that fails (issue #130). See t/scanout-fail/run.sh.
if dep_cmocka.found() and have_mirror_test
  test('scanout-fail', find_program('t/scanout-fail/run.sh'),
    args: [labwc_exe, mirror_client],
    is_parallel: false, timeout: 120)
endif

# Title bar buttons, middle click, snapping, focus stealing. See t/windows/run.sh.
if dep_cmocka.found() and have_windows_test
  test('windows', find_program('t/windows/run.sh'),
    args: [labwc_exe, windows_test_args],
    is_parallel: false, timeout: 120)
  # Windows dragged into a custom snap layout's areas with the gap (issue #114). See t/snap-zones/run.sh.
  test('snap-zones', find_program('t/snap-zones/run.sh'),
    args: [labwc_exe, windows_test_args[0]],
    is_parallel: false, timeout: 120)
endif

# Alt+Tab while a drag and drop is held (issue #67). See t/dnd-switch/run.sh.
if dep_cmocka.found() and have_dnd_switch_test
  test('dnd-switch', find_program('t/dnd-switch/run.sh'),
    args: [labwc_exe, dnd_switch_client],
    is_parallel: false, timeout: 120)
endif

# The keyboard and a Wine-like X11 window (issues #107, #122). See t/x11-focus/run.sh.
if dep_cmocka.found() and have_x11_focus_test
  test('x11-focus', find_program('t/x11-focus/run.sh'),
    args: [labwc_exe, dnd_switch_client, x11_focus_wine_window],
    is_parallel: false, timeout: 240)
endif

# The X11 stacking order and focus that X11 programs read. See t/x11-stacking/run.sh.
if dep_cmocka.found() and have_x11_focus_test
  test('x11-stacking', find_program('t/x11-stacking/run.sh'),
    args: [labwc_exe, dnd_switch_client, x11_focus_wine_window, x11_stacking_probe],
    is_parallel: false, timeout: 120)
endif

# The "pid" and "xwayland" of the control socket's "windows" entries. See t/window-pid/run.sh.
if dep_cmocka.found() and have_x11_focus_test
  test('window-pid', find_program('t/window-pid/run.sh'),
    args: [labwc_exe, dnd_switch_client, x11_focus_wine_window],
    is_parallel: false, timeout: 90)
endif

# _NET_WM_SYNC_REQUEST of X11 windows (issue #131). See t/xsync/run.sh.
if dep_cmocka.found() and have_xsync_test
  test('xsync', find_program('t/xsync/run.sh'),
    args: [labwc_exe, dnd_switch_client, xsync_client],
    is_parallel: false, timeout: 200)
endif

# GTK 4.24 and Tessel's blur client on one surface. See t/blur-twice/run.sh.
if dep_cmocka.found() and have_blur_twice_test
  test('blur-twice', find_program('t/blur-twice/run.sh'),
    args: [labwc_exe, blur_twice_client],
    is_parallel: false, timeout: 60)
endif

# Interactive resizes of slow clients (issue #131). See t/resize-pacing/run.sh.
if dep_cmocka.found() and have_resize_pacing_test
  test('resize-pacing', find_program('t/resize-pacing/run.sh'),
    args: [labwc_exe, resize_pacing_args],
    is_parallel: false, timeout: 320)
endif

# MoveToOutput next/previous, extra mouse buttons, finding the pointer
# (issues #115, #117, #114). See t/input-extras/run.sh.
if dep_cmocka.found() and have_input_extras_test
  test('input-extras', find_program('t/input-extras/run.sh'),
    args: [labwc_exe, input_extras_client],
    is_parallel: false, timeout: 200)
endif

# No wayland-sessions entry and no portals.conf here: the Tessel session entry
# and xdg-desktop-portal-tessel provide them.

# Install tessel-wc-session.target so that systemd user services with
# WantedBy=graphical-session.target can be started and stopped in sync
# with a tessel-wc session (see tessel-wc(1) SESSION MANAGEMENT for the opt-in
# autostart/shutdown snippet).
systemd_feat = get_option('systemd-session')
systemd = dependency('systemd', required: systemd_feat)
if systemd.found()
  install_data('data/tessel-wc-session.target',
    install_dir: systemd.get_variable('systemduserunitdir'))
endif

icons = ['tessel-wc-symbolic.svg', 'tessel-wc.svg']
foreach icon : icons
  icon_path = join_paths('data', icon)
  install_data(icon_path, install_dir: get_option('datadir') / 'icons/hicolor/scalable/apps')
endforeach
