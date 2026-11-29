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
