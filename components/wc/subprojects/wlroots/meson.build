project(
	'wlroots',
	'c',
	version: '0.20.2',
	license: 'MIT',
	meson_version: '>=1.3',
	default_options: [
		'c_std=' + (meson.version().version_compare('>=1.4.0') ? 'c23,c11' : 'c11'),
		'warning_level=2',
		'werror=true',
		'wrap_mode=nodownload',
	],
)

version = meson.project_version().split('-')[0]
version_major = version.split('.')[0]
version_minor = version.split('.')[1]
versioned_name = '@0@-@1@.@2@'.format(meson.project_name(), version_major, version_minor)

little_endian = target_machine.endian() == 'little'
big_endian = target_machine.endian() == 'big'

add_project_arguments([
	'-D_POSIX_C_SOURCE=200809L',
	'-DWLR_USE_UNSTABLE',
	'-DWLR_PRIVATE=',
	'-DWLR_LITTLE_ENDIAN=@0@'.format(little_endian.to_int()),
	'-DWLR_BIG_ENDIAN=@0@'.format(big_endian.to_int()),
], language: 'c')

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

	'-Wno-missing-braces',
	'-Wno-missing-field-initializers',
	'-Wno-unused-parameter',
]), language: 'c')

fs = import('fs')

# Strip relative path prefixes from the code if possible, otherwise hide them.
relative_dir = fs.relative_to(meson.current_source_dir(), meson.global_build_root()) + '/'
if cc.has_argument('-fmacro-prefix-map=/prefix/to/hide=')
	add_project_arguments(
		'-fmacro-prefix-map=@0@='.format(relative_dir),
		language: 'c',
	)
else
	add_project_arguments(
		'-D_WLR_REL_SRC_DIR="@0@"'.format(relative_dir),
		language: 'c',
	)
endif

features = {
	'drm-backend': false,
	'x11-backend': false,
	'libinput-backend': false,
	'xwayland': false,
	'gles2-renderer': false,
	'vulkan-renderer': false,
	'gbm-allocator': false,
	'udmabuf-allocator': false,
	'session': false,
	'color-management': false,
}
internal_features = {
	'xcb-errors': false,
	'egl': false,
	'libliftoff': false,
}
internal_config = configuration_data()

wayland_kwargs = {
	'version': '>=1.24.0',
	'fallback': 'wayland',
	'default_options': [
		'tests=false',
		'documentation=false',
	],
}
wayland_server = dependency('wayland-server',
	kwargs: wayland_kwargs,
)

drm = dependency('libdrm',
	version: '>=2.4.129',
	fallback: 'libdrm',
	default_options: [
		'auto_features=disabled',
		'tests=false',
	],
)
xkbcommon = dependency('xkbcommon',
	version: '>=1.8.0',
	fallback: 'libxkbcommon',
	default_options: [
		'enable-tools=false',
		'enable-x11=false',
		'enable-docs=false',
		'enable-xkbregistry=false',
	],
)
pixman = dependency('pixman-1',
	version: '>=0.43.0',
	fallback: 'pixman',
	default_options: ['werror=false'],
)
math = cc.find_library('m')
rt = cc.find_library('rt')

wlr_files = []
wlr_deps = [
	wayland_server,
	drm,
	xkbcommon,
	pixman,
	math,
	rt,
]

subdir('protocol')
subdir('render')

subdir('backend')
subdir('types')
subdir('util')
subdir('xcursor')
subdir('xwayland')

subdir('include')

wlr_inc = include_directories('include')

symbols_file = 'wlroots.syms'
symbols_flag = '-Wl,--version-script,@0@/@1@'.format(meson.current_source_dir(), symbols_file)
lib_wlr = library(
	versioned_name, wlr_files,
	dependencies: wlr_deps,
	include_directories: [wlr_inc],
	install: get_option('install'),
	link_args: symbols_flag,
	link_depends: symbols_file,
)

wlr_vars = {}
foreach name, have : features
	wlr_vars += { 'have_' + name.underscorify(): have.to_string() }
endforeach

wlroots = declare_dependency(
	link_with: lib_wlr,
	dependencies: wlr_deps,
	include_directories: wlr_inc,
	variables: wlr_vars,
)

meson.override_dependency(versioned_name, wlroots)

summary(features + internal_features, bool_yn: true)

if get_option('examples')
	subdir('examples')
	subdir('tinywl')
endif

if get_option('install')
	pkgconfig = import('pkgconfig')
	pkgconfig.generate(
		lib_wlr,
		name: versioned_name,
		description: 'Wayland compositor library',
		subdirs: versioned_name,
		url: 'https://gitlab.freedesktop.org/wlroots/wlroots',
		variables: wlr_vars,
	)
endif

if get_option('background-blur-tests')
	blur_test = executable('test-background-blur', 'tests/background_blur.c',
		dependencies: wlroots,
		include_directories: wlr_inc,
	)
	test('background-blur', blur_test, env: ['WLR_RENDERER=pixman'])
	corner_clip_test = executable('test-corner-clip', 'tests/corner_clip.c',
		dependencies: wlroots,
		include_directories: wlr_inc,
		c_args: ['-UNDEBUG'],
	)
	test('corner-clip', corner_clip_test)
endif

if get_option('background-blur-tests') and lcms2.found()
	executable('test-hdr-pattern-server', 'tests/hdr_pattern_server.c', dependencies: [wlroots, xkbcommon], include_directories: wlr_inc)
	color_test = executable('test-color-management', 'tests/color_management.c',
		dependencies: [wlroots, lcms2], include_directories: wlr_inc)
	test('color-management-cpu', color_test, args: ['--cpu'])
endif

if get_option('xwayland-tests') and features['xwayland']
	xwayland_test = executable('test-xwayland-associate', 'tests/xwayland_associate.c',
		dependencies: wlroots, include_directories: wlr_inc,
		c_args: ['-UNDEBUG'])
	test('xwayland-associate', xwayland_test)
endif

# Needs -Ddefault_library=static: it calls into the DRM backend
if get_option('drm-tests') and features['drm-backend']
	drm_connectors_test = executable('test-drm-connectors', 'tests/drm_connectors.c',
		dependencies: wlroots,
		include_directories: wlr_inc,
		c_args: ['-UNDEBUG'])
	test('drm-connectors', drm_connectors_test)
	# Tessel issue #83: the renderer choice for monitors of a secondary GPU
	renderer_choice_test = executable('test-renderer-choice', 'tests/renderer_choice.c',
		dependencies: wlroots,
		include_directories: wlr_inc,
		c_args: ['-UNDEBUG'])
	test('renderer-choice', renderer_choice_test)
endif

if get_option('frame-timing-tests')
	frame_timing_test = executable('test-frame-timing',
		['tests/frame_timing.c',
			protocols_client_header['fifo-v1'],
			protocols_client_header['commit-timing-v1'],
			protocols_client_header['presentation-time']],
		dependencies: [wlroots, dependency('wayland-client')],
		include_directories: wlr_inc,
		c_args: ['-UNDEBUG'])
	test('frame-timing', frame_timing_test)
endif
