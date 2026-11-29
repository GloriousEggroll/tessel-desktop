/* Private test fixture: synthetic HDR output, never a physical display. */
#include <assert.h>
#include <drm_fourcc.h>
#include <linux/input-event-codes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wlr/backend/headless.h>
#include <wlr/interfaces/wlr_keyboard.h>
#include <wlr/render/allocator.h>
#include <wlr/types/wlr_compositor.h>
#include <wlr/types/wlr_color_management_v1.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_seat.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <wlr/types/wlr_subcompositor.h>
#include <wlr/util/log.h>
#include <xkbcommon/xkbcommon.h>

static struct wl_display *display;
static struct wlr_scene *scene;
static struct wlr_output *output;
static struct wlr_seat *seat;
static struct wlr_keyboard keyboard;
static int reference_kind;
struct view { struct wlr_xdg_toplevel *top; struct wl_listener commit, map, destroy; };
static void commit(struct wl_listener *listener, void *data) {
    struct view *view = wl_container_of(listener, view, commit);
    if (view->top->base->initial_commit) {
        wlr_xdg_toplevel_set_size(view->top, 1280, 720);
        wlr_xdg_toplevel_set_fullscreen(view->top, true);
    }
}
static void mapped(struct wl_listener *listener, void *data) {
    struct view *view = wl_container_of(listener, view, map);
    struct wlr_surface *surface = view->top->base->surface;
    const struct wlr_image_description_v1_data *desc = wlr_surface_get_image_description_v1_data(surface);
    assert(desc && desc->tf_named == (reference_kind ? (reference_kind == 2 ? WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_BT1886 : WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_COMPOUND_POWER_2_4) : WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ));
    assert(desc->primaries_named == (reference_kind ? WP_COLOR_MANAGER_V1_PRIMARIES_SRGB : WP_COLOR_MANAGER_V1_PRIMARIES_BT2020));
    struct wlr_texture *texture = surface->buffer->texture;
    uint32_t pixel;
    assert(wlr_texture_read_pixels(texture, &(struct wlr_texture_read_pixels_options){
        .data = &pixel, .format = DRM_FORMAT_XRGB2101010, .stride = 4,
        .src_box = {.x = 680, .y = 400, .width = 1, .height = 1}}));
    // 400 nit ST 2084 is code 668 at 10-bit. Directly verify the client's patch.
    if (reference_kind) assert(pixel == 1023);
    else assert(abs((int)(pixel & 1023) - 668) <= 1);
    wlr_surface_send_enter(surface, output);
    wlr_seat_keyboard_notify_enter(seat, surface, NULL, 0, &keyboard.modifiers);
    puts(reference_kind ? "MAPPED SDR reference" : "MAPPED PQ10 400 nits"); fflush(stdout);
}
static void destroyed(struct wl_listener *listener, void *data) {
    struct view *view = wl_container_of(listener, view, destroy);
    wl_list_remove(&view->commit.link); wl_list_remove(&view->map.link); wl_list_remove(&view->destroy.link); free(view);
}
static void new_top(struct wl_listener *listener, void *data) {
    struct view *view = calloc(1, sizeof(*view)); view->top = data;
    wlr_scene_xdg_surface_create(&scene->tree, view->top->base);
    view->commit.notify = commit; wl_signal_add(&view->top->base->surface->events.commit, &view->commit);
    view->map.notify = mapped; wl_signal_add(&view->top->base->surface->events.map, &view->map);
    view->destroy.notify = destroyed; wl_signal_add(&view->top->events.destroy, &view->destroy);
}
static int command(int fd, uint32_t mask, void *data) {
    char c;
    if (read(fd, &c, 1) != 1) { wl_display_terminate(display); return 0; }
    if (c == 'q') wl_display_terminate(display);
    else if (c == 'd') { wlr_output_destroy_global(output); }
    else if (c == 'm') {
        output->image_description = NULL;
        struct wlr_output_event_commit event = {.output = output, .state = &(struct wlr_output_state){.committed = WLR_OUTPUT_STATE_IMAGE_DESCRIPTION}};
        wl_signal_emit_mutable(&output->events.commit, &event);
    } else {
        uint32_t key = c == 'a' ? KEY_ENTER : c == 'h' ? KEY_H : c == '+' ? KEY_RIGHT : KEY_ESC;
        wlr_seat_keyboard_notify_key(seat, 1, key, WL_KEYBOARD_KEY_STATE_PRESSED);
        wlr_seat_keyboard_notify_key(seat, 2, key, WL_KEYBOARD_KEY_STATE_RELEASED);
    }
    return 0;
}
int main(int argc, char **argv) {
    reference_kind = argc > 1 && !strcmp(argv[1], "sdr-srgb") ? 1 : argc > 1 && !strcmp(argv[1], "sdr-709") ? 2 : 0;
    setbuf(stdout, NULL); wlr_log_init(WLR_ERROR, NULL);
    display = wl_display_create();
    struct wlr_backend *backend = wlr_headless_backend_create(wl_display_get_event_loop(display));
    struct wlr_renderer *renderer = wlr_renderer_autocreate(backend); assert(renderer);
    struct wlr_allocator *allocator = wlr_allocator_autocreate(backend, renderer); assert(allocator);
    assert(wlr_renderer_init_wl_display(renderer, display));
    wlr_compositor_create(display, 6, renderer); wlr_subcompositor_create(display);
    scene = wlr_scene_create();
    const enum wp_color_manager_v1_render_intent intents[] = {WP_COLOR_MANAGER_V1_RENDER_INTENT_RELATIVE, WP_COLOR_MANAGER_V1_RENDER_INTENT_PERCEPTUAL};
    const enum wp_color_manager_v1_transfer_function tfs[] = {WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_ST2084_PQ, WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_BT1886, WP_COLOR_MANAGER_V1_TRANSFER_FUNCTION_COMPOUND_POWER_2_4};
    const enum wp_color_manager_v1_primaries primaries[] = {WP_COLOR_MANAGER_V1_PRIMARIES_BT2020, WP_COLOR_MANAGER_V1_PRIMARIES_SRGB};
    struct wlr_color_manager_v1 *cm = wlr_color_manager_v1_create(display, 2, &(struct wlr_color_manager_v1_options){
        .features.parametric = true, .render_intents = intents, .render_intents_len = 2,
        .transfer_functions = tfs, .transfer_functions_len = sizeof(tfs) / sizeof(tfs[0]),
        .primaries = primaries, .primaries_len = sizeof(primaries) / sizeof(primaries[0])});
    assert(cm); wlr_scene_set_color_manager_v1(scene, cm);
    output = wlr_headless_add_output(backend, 1280, 720);
    assert(wlr_output_init_render(output, allocator, renderer));
    struct wlr_output_state initial; wlr_output_state_init(&initial);
    wlr_output_state_set_enabled(&initial, true); wlr_output_state_set_render_format(&initial, DRM_FORMAT_XRGB2101010);
    assert(wlr_output_commit_state(output, &initial)); wlr_output_state_finish(&initial);
    // Only this fixture advertises HDR on a virtual monitor.
    output->image_description_value = (struct wlr_output_image_description){
        .primaries = WLR_COLOR_NAMED_PRIMARIES_BT2020, .transfer_function = WLR_COLOR_TRANSFER_FUNCTION_ST2084_PQ,
        .reference_luminance = 203, .target_luminance = {.min = .001, .max = 1000}, .target_max_fall = 400};
    if (argc < 2 || strcmp(argv[1], "sdr")) output->image_description = &output->image_description_value;
    wlr_output_create_global(output, display);
    seat = wlr_seat_create(display, "test-seat");
    static const struct wlr_keyboard_impl impl = {.name = "test"};
    wlr_keyboard_init(&keyboard, &impl, "test");
    struct xkb_context *context = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    struct xkb_keymap *keymap = xkb_keymap_new_from_names(context, NULL, XKB_KEYMAP_COMPILE_NO_FLAGS);
    assert(wlr_keyboard_set_keymap(&keyboard, keymap)); xkb_keymap_unref(keymap); xkb_context_unref(context);
    wlr_seat_set_keyboard(seat, &keyboard); wlr_seat_set_capabilities(seat, WL_SEAT_CAPABILITY_KEYBOARD);
    struct wlr_xdg_shell *shell = wlr_xdg_shell_create(display, 3);
    struct wl_listener top = {.notify = new_top}; wl_signal_add(&shell->events.new_toplevel, &top);
    wl_event_loop_add_fd(wl_display_get_event_loop(display), STDIN_FILENO, WL_EVENT_READABLE, command, NULL);
    assert(wlr_backend_start(backend));
    const char *socket = wl_display_add_socket_auto(display); assert(socket); puts(socket);
    wl_display_run(display);
    wl_display_destroy_clients(display); wl_list_remove(&top.link); wlr_scene_node_destroy(&scene->tree.node);
    wlr_keyboard_finish(&keyboard); wlr_backend_destroy(backend); wlr_allocator_destroy(allocator); wlr_renderer_destroy(renderer); wl_display_destroy(display);
}
