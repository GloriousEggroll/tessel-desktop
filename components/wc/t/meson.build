test_deps = [
  dep_cmocka,
  glib,
  xml2,
  wlroots,
  math,
]

test_lib = static_library(
  'test_lib',
  sources: files(
    '../src/common/buf.c',
    '../src/common/mem.c',
    '../src/common/string-helpers.c',
    '../src/common/xml.c',
    '../src/common/parse-bool.c',
    '../src/config/gesturebind.c',
  ),
  include_directories: [labwc_inc],
  dependencies: test_deps,
)

tests = [
  'buf-simple',
  'str',
  'xml',
  'gesture',
]

foreach t : tests
  test(
    'test_@0@'.format(t),
    executable(
      'test_@0@'.format(t),
      sources: '@0@.c'.format(t),
      include_directories: [labwc_inc],
      link_with: [test_lib],
      dependencies: test_deps,
    ),
    is_parallel: false,
  )
endforeach

# The touchpad gesture handlers, with the compositor around them stubbed
test(
  'test_gesture-handlers',
  executable(
    'test_gesture-handlers',
    sources: ['gesture-handlers.c', '../src/input/gestures.c'],
    include_directories: [labwc_inc],
    link_with: [test_lib],
    dependencies: test_deps + [server_protos, wayland_server, xkbcommon, input, pixman, cairo, pangocairo],
  ),
  is_parallel: false,
)

# Issue #51: XTEST input of an X11 client reaches Wayland windows through
# the compositor (xwayland-eis.c). Run in a private headless tessel-wc; the
# test is skipped when Xwayland is not installed. See xtest/run.sh.
xtest_x11 = dependency('x11', required: false)
xtest_xtst = dependency('xtst', required: false)
xtest_wayland_client = dependency('wayland-client', required: false)
have_xtest_test = have_libeis and xtest_x11.found() and xtest_xtst.found() \
  and xtest_wayland_client.found()
if have_xtest_test
  xtest_xdg_shell = wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml'
  xtest_wl_input_log = executable(
    'wl-input-log',
    sources: [
      'xtest/wl-input-log.c',
      custom_target('xtest_xdg_shell_c', input: xtest_xdg_shell,
        output: 'xtest-@BASENAME@-protocol.c',
        command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@']),
      custom_target('xtest_xdg_shell_h', input: xtest_xdg_shell,
        output: 'xtest-@BASENAME@-client-protocol.h',
        command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@']),
    ],
    dependencies: [xtest_wayland_client],
  )
  xtest_send = executable(
    'xtest-send',
    sources: 'xtest/xtest-send.c',
    dependencies: [xtest_x11, xtest_xtst],
  )

  # Issue #78: a key held on one keyboard stays held for the client. The
  # XTEST keyboards stand for physical ones. See held-keys/run.sh.
  held_keys_protocols = []
  foreach name, xml : {
    'xdg-shell': xtest_xdg_shell,
    'text-input': wl_protocol_dir / 'unstable/text-input/text-input-unstable-v3.xml',
    'input-method': meson.current_source_dir() / 'held-keys/input-method-unstable-v2.xml',
    'virtual-keyboard': meson.current_source_dir() / 'held-keys/virtual-keyboard-unstable-v1.xml',
  }
    held_keys_protocols += custom_target('held_keys_@0@_c'.format(name), input: xml,
      output: 'held-keys-@0@-protocol.c'.format(name),
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    held_keys_protocols += custom_target('held_keys_@0@_h'.format(name), input: xml,
      output: 'held-keys-@0@-client-protocol.h'.format(name),
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  held_keys = executable(
    'held-keys',
    sources: ['held-keys/held-keys.c'] + held_keys_protocols,
    dependencies: [xtest_wayland_client, xtest_x11, xtest_xtst],
  )
  held_keys_run = find_program('held-keys/run.sh')

  # Keys of applications without the focus. See global-shortcuts/run.sh.
  global_shortcuts_xml = meson.project_source_root() / 'protocols/tessel-global-shortcuts-v1.xml'
  global_shortcuts_client = executable(
    'shortcuts-client',
    sources: [
      'global-shortcuts/shortcuts-client.c',
      custom_target('global_shortcuts_c', input: global_shortcuts_xml,
        output: 'global-shortcuts-protocol.c',
        command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@']),
      custom_target('global_shortcuts_h', input: global_shortcuts_xml,
        output: 'global-shortcuts-client-protocol.h',
        command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@']),
    ],
    dependencies: [xtest_wayland_client, xkbcommon],
  )
  global_shortcuts_run = find_program('global-shortcuts/run.sh')

  # Issue #128: a layer-shell popup with the keyboard whose client hangs. See
  # hung-layer/run.sh.
  hung_layer_protocols = []
  foreach name, xml : {
    'xdg-shell': xtest_xdg_shell,
    'layer-shell': meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml',
  }
    hung_layer_protocols += custom_target('hung_layer_@0@_c'.format(name), input: xml,
      output: 'hung-layer-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    hung_layer_protocols += custom_target('hung_layer_@0@_h'.format(name), input: xml,
      output: 'hung-layer-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  hung_layer_client = executable(
    'hung-layer-client',
    sources: ['hung-layer/client.c'] + hung_layer_protocols,
    dependencies: [xtest_wayland_client],
  )
  hung_layer_run = find_program('hung-layer/run.sh')

  # Issue #128: layer surfaces are configured again only for a new size. See
  # layer-configure/run.sh.
  layer_configure_protocols = []
  foreach name, xml : {
    'xdg-shell': xtest_xdg_shell,
    'layer-shell': meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml',
  }
    layer_configure_protocols += custom_target('layer_configure_@0@_c'.format(name), input: xml,
      output: 'layer-configure-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    layer_configure_protocols += custom_target('layer_configure_@0@_h'.format(name), input: xml,
      output: 'layer-configure-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  layer_configure_client = executable(
    'layer-configure-client',
    sources: ['layer-configure/client.c'] + layer_configure_protocols,
    dependencies: [xtest_wayland_client],
  )
  layer_configure_run = find_program('layer-configure/run.sh')

  # Issue #128: a bound key whose release never comes. See stuck-repeat/run.sh.
  stuck_repeat_run = find_program('stuck-repeat/run.sh')

  xtest_run = find_program('xtest/run.sh')
  xtest_keybind_run = find_program('xtest/keybind.sh')
endif

# The control socket request send-window-output and the MoveToOutput keyboard
# default in a private headless tessel-wc with two outputs. See send-output/run.sh.
send_output_wayland_client = dependency('wayland-client', required: false)
have_send_output_test = send_output_wayland_client.found()
if have_send_output_test
  send_output_protocols = []
  foreach pair : [
    ['xdg-shell', wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml'],
    ['layer-shell', meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml'],
  ]
    name = pair[0]
    xml = pair[1]
    send_output_protocols += custom_target('send_output_@0@_c'.format(name), input: xml,
      output: '@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    send_output_protocols += custom_target('send_output_@0@_h'.format(name), input: xml,
      output: '@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  send_output_window = executable(
    'wl-window',
    sources: ['send-output/wl-window.c'] + send_output_protocols,
    dependencies: [send_output_wayland_client],
  )
  send_output_run = find_program('send-output/run.sh')
endif

# The control socket request "icon <size> <app id>": an X11 window's
# _NET_WM_ICON as a PNG for the dock. See icon/run.sh (skipped without Xwayland).
icon_x11 = dependency('x11', required: false)
have_icon_test = have_xwayland and icon_x11.found()
if have_icon_test
  icon_window = executable(
    'x11-icon-window',
    sources: 'icon/x11-icon-window.c',
    dependencies: [icon_x11],
  )
  icon_run = find_program('icon/run.sh')
endif

# An output that shows another one's picture: the control socket request
# mirror-output. See mirror/run.sh.
mirror_wayland_client = dependency('wayland-client', required: false)
have_mirror_test = mirror_wayland_client.found()
if have_mirror_test
  mirror_protocols = []
  foreach pair : [
    ['xdg-shell', wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml'],
    ['session-lock', wl_protocol_dir / 'staging/ext-session-lock/ext-session-lock-v1.xml'],
    ['layer-shell', meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml'],
    ['virtual-pointer', meson.current_source_dir() / 'mirror/wlr-virtual-pointer-unstable-v1.xml'],
  ]
    name = pair[0]
    xml = pair[1]
    mirror_protocols += custom_target('mirror_@0@_c'.format(name), input: xml,
      output: 'mirror-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    mirror_protocols += custom_target('mirror_@0@_h'.format(name), input: xml,
      output: 'mirror-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  mirror_client = executable(
    'mirror-client',
    sources: ['mirror/mirror-client.c'] + mirror_protocols,
    dependencies: [mirror_wayland_client],
  )
  mirror_run = find_program('mirror/run.sh')
endif

# Title bar buttons, a middle click on a title bar, snapping and
# <focusStealingPrevention>. See windows/run.sh.
windows_wayland_client = dependency('wayland-client', required: false)
windows_x11 = dependency('x11', required: false)
have_windows_test = windows_wayland_client.found()
if have_windows_test
  windows_protocols = []
  foreach name, xml : {
    'xdg-shell': wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml',
    'xdg-activation': wl_protocol_dir / 'staging/xdg-activation/xdg-activation-v1.xml',
    'layer-shell': meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml',
    'virtual-pointer': meson.current_source_dir() / 'mirror/wlr-virtual-pointer-unstable-v1.xml',
  }
    windows_protocols += custom_target('windows_@0@_c'.format(name), input: xml,
      output: 'windows-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    windows_protocols += custom_target('windows_@0@_h'.format(name), input: xml,
      output: 'windows-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  windows_test_args = [executable(
    'windows-client',
    sources: ['windows/client.c'] + windows_protocols,
    dependencies: [windows_wayland_client],
  )]
  if have_xwayland and windows_x11.found()
    windows_test_args += executable(
      'x11-window',
      sources: 'windows/x11-window.c',
      dependencies: [windows_x11],
    )
  endif
endif

# Issue #67: Alt+Tab while a button holds a drag and drop. See dnd-switch/run.sh.
dnd_switch_wayland_client = dependency('wayland-client', required: false)
have_dnd_switch_test = dnd_switch_wayland_client.found()
if have_dnd_switch_test
  dnd_switch_protocols = []
  foreach name, xml : {
    'xdg-shell': wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml',
    'layer-shell': meson.project_source_root() / 'protocols/wlr-layer-shell-unstable-v1.xml',
    'virtual-pointer': meson.current_source_dir() / 'mirror/wlr-virtual-pointer-unstable-v1.xml',
    'virtual-keyboard': meson.current_source_dir() / 'held-keys/virtual-keyboard-unstable-v1.xml',
    'foreign-toplevel': meson.current_source_dir() / 'dnd-switch/wlr-foreign-toplevel-management-unstable-v1.xml',
  }
    dnd_switch_protocols += custom_target('dnd_switch_@0@_c'.format(name), input: xml,
      output: 'dnd-switch-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    dnd_switch_protocols += custom_target('dnd_switch_@0@_h'.format(name), input: xml,
      output: 'dnd-switch-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  dnd_switch_client = executable(
    'dnd-switch-client',
    sources: ['dnd-switch/client.c'] + dnd_switch_protocols,
    dependencies: [dnd_switch_wayland_client],
  )
endif

# GTK 4.24 and Tessel's blur client: two background effects for one surface.
# See blur-twice/run.sh.
have_blur_twice_test = dnd_switch_wayland_client.found()
if have_blur_twice_test
  blur_twice_protocols = []
  foreach kind : ['private-code', 'client-header']
    blur_twice_protocols += custom_target('blur_twice_@0@'.format(kind),
      input: meson.project_source_root() / 'protocols/ext-background-effect-v1.xml',
      output: kind == 'private-code' ? 'blur-twice-@BASENAME@-protocol.c' : 'blur-twice-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, kind, '@INPUT@', '@OUTPUT@'])
  endforeach
  blur_twice_client = executable(
    'blur-twice-client',
    sources: ['blur-twice/client.c'] + blur_twice_protocols,
    dependencies: [dnd_switch_wayland_client],
  )
endif

# Issues #107 and #122: the keyboard and an X11 window that takes the focus as
# Wine does. See x11-focus/run.sh.
x11_focus_x11 = dependency('x11', required: false)
have_x11_focus_test = have_dnd_switch_test and have_xwayland and x11_focus_x11.found()
if have_x11_focus_test
  x11_focus_wine_window = executable(
    'wine-window',
    sources: 'x11-focus/wine-window.c',
    dependencies: [x11_focus_x11],
  )
  # What X11 programs (GPU Screen Recorder) see of the stacking and focus.
  # See x11-stacking/run.sh.
  x11_stacking_probe = executable(
    'x11-probe',
    sources: 'x11-stacking/x11-probe.c',
    dependencies: [x11_focus_x11],
  )
endif

# Issue #131: _NET_WM_SYNC_REQUEST of X11 windows. See xsync/run.sh.
xsync_xext = dependency('xext', required: false)
have_xsync_test = have_x11_focus_test and xsync_xext.found()
if have_xsync_test
  xsync_client = executable('xsync-client', sources: 'xsync/xsync-client.c',
    c_args: ['-D_POSIX_C_SOURCE=200809L'],
    dependencies: [x11_focus_x11, xsync_xext])
endif

# Issue #131: interactive resizes of slow Wayland and X11 clients from the top
# and left edges. See resize-pacing/run.sh.
resize_pacing_wayland_client = dependency('wayland-client', required: false)
resize_pacing_x11 = dependency('x11', required: false)
have_resize_pacing_test = resize_pacing_wayland_client.found()
if have_resize_pacing_test
  resize_pacing_protocols = []
  foreach name, xml : {
    'xdg-shell': wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml',
    'virtual-pointer': meson.current_source_dir() / 'mirror/wlr-virtual-pointer-unstable-v1.xml',
  }
    resize_pacing_protocols += custom_target('resize_pacing_@0@_c'.format(name), input: xml,
      output: 'resize-pacing-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    resize_pacing_protocols += custom_target('resize_pacing_@0@_h'.format(name), input: xml,
      output: 'resize-pacing-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  resize_pacing_args = [executable(
    'resize-pacing-client',
    sources: ['resize-pacing/client.c'] + resize_pacing_protocols,
    dependencies: [resize_pacing_wayland_client],
  )]
  resize_pacing_xext = dependency('xext', required: false)
  if have_xwayland and resize_pacing_x11.found() and resize_pacing_xext.found()
    resize_pacing_args += executable(
      'resize-pacing-x11-client',
      sources: 'resize-pacing/x11-client.c',
      dependencies: [resize_pacing_x11, resize_pacing_xext],
    )
  endif
endif

# Issues #115, #117 and #114: MoveToOutput next/previous, extra mouse buttons
# (buttonMap, button codes, SendKeys) and finding the pointer. See
# input-extras/run.sh.
input_extras_wayland_client = dependency('wayland-client', required: false)
have_input_extras_test = input_extras_wayland_client.found()
if have_input_extras_test
  input_extras_protocols = []
  foreach name, xml : {
    'xdg-shell': wl_protocol_dir / 'stable/xdg-shell/xdg-shell.xml',
    'virtual-pointer': meson.current_source_dir() / 'mirror/wlr-virtual-pointer-unstable-v1.xml',
    'virtual-keyboard': meson.current_source_dir() / 'held-keys/virtual-keyboard-unstable-v1.xml',
  }
    input_extras_protocols += custom_target('input_extras_@0@_c'.format(name), input: xml,
      output: 'input-extras-@BASENAME@-protocol.c',
      command: [wayland_scanner, 'private-code', '@INPUT@', '@OUTPUT@'])
    input_extras_protocols += custom_target('input_extras_@0@_h'.format(name), input: xml,
      output: 'input-extras-@BASENAME@-client-protocol.h',
      command: [wayland_scanner, 'client-header', '@INPUT@', '@OUTPUT@'])
  endforeach
  input_extras_client = executable(
    'input-extras-client',
    sources: ['input-extras/client.c'] + input_extras_protocols,
    dependencies: [input_extras_wayland_client],
  )
endif
