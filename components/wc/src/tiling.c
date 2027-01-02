// SPDX-License-Identifier: GPL-2.0-only
/* Optional, event-driven tiling. All rectangles are logical outer-window boxes.
 * Control socket is per compositor, owner-only, datagram/nonblocking. No tiling
 * process polls windows or rewrites geometry through simulated keyboard input.
 */
#define _GNU_SOURCE
#include <cairo.h>
#include <errno.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <unistd.h>
#include <wlr/types/wlr_cursor.h>
#include <wlr/types/wlr_keyboard.h>
#include <wlr/types/wlr_scene.h>
#include <wlr/types/wlr_output_layout.h>
#include <wlr/types/wlr_xdg_shell.h>
#include <wlr/util/log.h>
#include "tiling.h"
#include "buffer.h"
#include "labwc.h"
#include "view.h"
#include "output.h"
#include "output-mirror.h"
#include "ssd.h"
#include "workspaces.h"
#include "window-rules.h"
#include "session-lock.h"
#include "foreign-toplevel/foreign.h"
#include "input/keyboard.h"
#include "config/rcxml.h"

struct tile;
struct layout {
    struct wl_list link;
    struct output *output;
    struct workspace *workspace;
    struct tile *root;
    bool scrolling;
    double scroll;
};
struct tile {
    struct tile *parent, *a, *b;
    struct layout *layout;
    struct view *view;
    struct wlr_box box;
    bool vertical;
    double ratio;
};
struct record {
    struct wl_list link;
    struct view *view;
    struct tile *tile;
    struct wlr_box original, floating_geo, bounds;
    bool floating, pseudo, scratch, scratch_visible, clipped, group_active;
    bool content_clipped;
    uint64_t parked_order;
    bool original_sticky;
    enum view_layer original_layer;
    unsigned group;
    int width;
    struct wlr_scene_tree *outline;
    struct wlr_scene_rect *outline_edges[4];
};
static struct wl_list layouts, records;
static bool initialized, enabled, arranging;
static unsigned next_group = 1;
static uint64_t next_parked_order = 1;
static struct wl_event_source *idle, *control_source;
static int control_fd = -1;
static char socket_path[sizeof(((struct sockaddr_un *)0)->sun_path)];
static struct view *last_active;
static int saved_width;
static bool outline_enabled = true;
static struct { char output[128]; float rgba[4]; } outline_colors[64];
static size_t outline_color_count;
static struct record *record_for(struct view *view);
static void clip_content(struct record *r);

static bool outline_fullscreen(struct view *v) {
    if (v->fullscreen) return true;
    if (!output_is_usable(v->output) || view_wants_decorations(v)) return false;
    struct wlr_box output;
    wlr_output_layout_get_box(server.output_layout, v->output->wlr_output, &output);
    /* Check the visible client geometry as well as an incoming configure. */
    struct wlr_box boxes[] = {v->current, v->pending};
    for (size_t i = 0; i < 2; i++)
        if (abs(boxes[i].x - output.x) <= 2 && abs(boxes[i].y - output.y) <= 2
            && abs(boxes[i].width - output.width) <= 2 && abs(boxes[i].height - output.height) <= 2)
            return true;
    return false;
}

static void update_outline(struct record *r) {
    struct view *v = r->view;
    bool visible = enabled && outline_enabled && server.active_view == v
        && v->mapped && !v->minimized && !r->clipped && !v->shaded
        && !outline_fullscreen(v)
        && !(server.session_lock_manager && server.session_lock_manager->locked);
    if (!visible) {
        if (r->outline) wlr_scene_node_set_enabled(&r->outline->node, false);
        return;
    }
    float color[4] = {.35f, .65f, .95f, 1.f};
    for (size_t i = 0; v->output && i < outline_color_count; i++)
        if (!strcmp(outline_colors[i].output, v->output->wlr_output->name))
            memcpy(color, outline_colors[i].rgba, sizeof(color));
    if (!r->outline) {
        r->outline = wlr_scene_tree_create(v->scene_tree);
        if (!r->outline) return;
        for (int i = 0; i < 4; i++) {
            r->outline_edges[i] = wlr_scene_rect_create(r->outline, 1, 1, color);
            if (!r->outline_edges[i]) {
                wlr_scene_node_destroy(&r->outline->node); r->outline = NULL; return;
            }
        }
    }
    struct border margin = ssd_get_margin(v->ssd);
    int x = -margin.left, y = -margin.top;
    int w = v->current.width + margin.left + margin.right;
    int h = v->current.height + margin.top + margin.bottom;
    if (w < 4 || h < 4) { wlr_scene_node_set_enabled(&r->outline->node, false); return; }
    struct wlr_box edges[] = {{x, y, w, 2}, {x, y + h - 2, w, 2},
                              {x, y + 2, 2, h - 4}, {x + w - 2, y + 2, 2, h - 4}};
    for (int i = 0; i < 4; i++) {
        wlr_scene_node_set_position(&r->outline_edges[i]->node, edges[i].x, edges[i].y);
        wlr_scene_rect_set_size(r->outline_edges[i], edges[i].width, edges[i].height);
        wlr_scene_rect_set_color(r->outline_edges[i], color);
    }
    wlr_scene_node_raise_to_top(&r->outline->node);
    wlr_scene_node_set_enabled(&r->outline->node, true);
}

void tiling_update_outline(struct view *view) {
    if (!initialized) return;
    struct record *r = record_for(view);
    if (r) { clip_content(r); update_outline(r); }
}

static struct record *record_for(struct view *view) {
    struct record *r;
    wl_list_for_each(r, &records, link) if (r->view == view) return r;
    return NULL;
}
static bool special(struct view *v) {
    return v->fullscreen || v->maximized != VIEW_AXIS_NONE;
}
static bool borderless_fullscreen(struct view *v) {
    if (v->auto_tiled || !output_is_usable(v->output) || view_wants_decorations(v)) return false;
    struct wlr_box output;
    wlr_output_layout_get_box(server.output_layout, v->output->wlr_output, &output);
    return abs(v->pending.x - output.x) <= 2 && abs(v->pending.y - output.y) <= 2
        && abs(v->pending.width - output.width) <= 2 && abs(v->pending.height - output.height) <= 2;
}
static bool eligible(struct view *v) {
    return v->mapped && !borderless_fullscreen(v) && !v->shaded && v->layer == VIEW_LAYER_NORMAL
        && !v->visible_on_all_workspaces && !view_has_strut_partial(v)
        && (!v->impl->get_parent || !v->impl->get_parent(v))
        && (!v->impl->is_modal_dialog || !v->impl->is_modal_dialog(v))
        && window_rules_get_property(v, "fixedPosition") != LAB_PROP_TRUE;
}
static bool available(struct record *r) {
    return r && r->view->mapped && !r->view->minimized && !r->floating
        && !r->scratch && !special(r->view);
}
static struct record *group_visible(struct record *r) {
    if (!r->group) return r;
    struct record *candidate = available(r) ? r : NULL, *other;
    wl_list_for_each(other, &records, link) {
        if (other->group != r->group || !available(other)) continue;
        if (other->view == server.active_view) return other;
        if (!candidate || other->group_active) candidate = other;
    }
    return candidate;
}
static struct record *tile_owner(struct record *r) {
    if (!r || r->tile || !r->group) return r;
    struct record *other;
    wl_list_for_each(other, &records, link)
        if (other->group == r->group && other->tile) return other;
    return r;
}
static bool leaf_visible(struct tile *t) {
    struct record *r = record_for(t->view);
    return r && group_visible(r) && available(group_visible(r));
}
static int count(struct tile *t) {
    if (!t) return 0;
    return t->view ? leaf_visible(t) : count(t->a) + count(t->b);
}
static void detach(struct record *r) {
    struct tile *t = r->tile;
    if (!t) return;
    struct tile *p = t->parent;
    if (!p) t->layout->root = NULL;
    else {
        struct tile *s = p->a == t ? p->b : p->a;
        s->parent = p->parent;
        if (!p->parent) t->layout->root = s;
        else if (p->parent->a == p) p->parent->a = s;
        else p->parent->b = s;
        free(p);
    }
    free(t);
    r->tile = NULL;
}
static struct layout *layout_for(struct view *v) {
    struct layout *l;
    wl_list_for_each(l, &layouts, link)
        if (l->output == v->output && l->workspace == v->workspace) return l;
    l = calloc(1, sizeof(*l));
    if (!l) return NULL;
    l->output = v->output;
    l->workspace = v->workspace;
    wl_list_insert(layouts.prev, &l->link);
    return l;
}
static struct tile *last_leaf(struct tile *t) {
    if (!t) return NULL;
    while (!t->view) t = t->b;
    return t;
}
static bool layout_area(struct layout *l, struct wlr_box *area);
static void split_layout(struct tile *t, struct wlr_box box, bool place);
static struct tile *largest_leaf(struct tile *t) {
    if (!t || !count(t)) return NULL;
    if (t->view) return t;
    struct tile *a = largest_leaf(t->a), *b = largest_leaf(t->b);
    if (!a || !b) return a ? a : b;
    return (long)b->box.width * b->box.height > (long)a->box.width * a->box.height ? b : a;
}
/* A new window splits the focused tile across its longer side, unless the
 * focused tile is less than half the size of the largest one. When several
 * windows arrive together (tiling was just turned on), each splits the largest
 * tile, so they form a grid rather than one row of slivers. */
static void attach(struct record *r, bool several) {
    struct layout *l = layout_for(r->view);
    if (!l) return;
    struct tile *t = calloc(1, sizeof(*t));
    if (!t) return;
    t->view = r->view; t->layout = l; t->ratio = .5;
    if (!l->root) l->root = t;
    else {
        /* Tiles attached earlier in this pass have no size yet: measure them. */
        struct wlr_box area;
        if (layout_area(l, &area)) split_layout(l->root, area, false);
        struct record *focus = record_for(last_active);
        struct tile *old = !several && focus && focus->tile && focus->tile->layout == l ? focus->tile : NULL;
        /* Halving an already small tile would leave two unusable ones. */
        struct tile *largest = largest_leaf(l->root);
        if (!old || (largest && 2L * old->box.width * old->box.height
                     < (long)largest->box.width * largest->box.height)) old = largest;
        if (!old) old = last_leaf(l->root);
        struct tile *p = calloc(1, sizeof(*p));
        if (!p) { free(t); return; }
        p->layout = l; p->parent = old->parent; p->a = old; p->b = t; p->ratio = .5;
        struct wlr_box box = old->box;
        if (!box.width) box = output_usable_area_in_layout_coords(l->output);
        p->vertical = box.height > box.width;
        if (!p->parent) l->root = p;
        else if (p->parent->a == old) p->parent->a = p;
        else p->parent->b = p;
        t->parent = old->parent = p;
    }
    r->tile = t;
}
static void set_hidden(struct record *r, bool hidden) {
    if (r->clipped == hidden) return;
    r->clipped = hidden;
    wlr_scene_node_set_enabled(&r->view->scene_tree->node,
        !hidden && r->view->mapped && !r->view->minimized);
}
/* Client hints are preferences within a tile, never permission to cover another
 * tile or output. Some clients also commit a larger buffer than configured;
 * constrain their displayed geometry and input region to the same allocation. */
static bool bounded(struct record *r) {
    return enabled && r && available(r) && !wlr_box_empty(&r->bounds)
        && !(server.grabbed_view == r->view
             && server.input_mode != LAB_INPUT_STATE_PASSTHROUGH);
}
void tiling_constrain_geometry(struct view *v, struct wlr_box *box) {
    struct record *r = initialized ? record_for(v) : NULL;
    if (!bounded(r)) return;
    box->x = r->bounds.x; box->y = r->bounds.y;
    box->width = fmin(box->width, r->bounds.width);
    box->height = fmin(box->height, r->bounds.height);
}
static void clip_content(struct record *r) {
    struct view *v = r->view;
    if (!v->content_tree) { r->content_clipped = false; return; }
    if (bounded(r)) {
        struct wlr_box clip = {0, 0, fmin(v->current.width, r->bounds.width),
                              fmin(v->current.height, r->bounds.height)};
        struct wlr_xdg_surface *xdg = wlr_xdg_surface_try_from_wlr_surface(v->surface);
        if (xdg) { clip.x = xdg->geometry.x; clip.y = xdg->geometry.y; }
        wlr_scene_subsurface_tree_set_clip(&v->content_tree->node, &clip);
        r->content_clipped = true;
    } else if (r->content_clipped) {
        wlr_scene_subsurface_tree_set_clip(&v->content_tree->node, NULL);
        r->content_clipped = false;
    }
}
static bool configure(struct record *r, struct wlr_box outer) {
    struct view *v = r->view;
    struct border margin = ssd_get_margin(v->ssd);
    struct wlr_box box = {outer.x + margin.left, outer.y + margin.top,
        outer.width - margin.left - margin.right, outer.height - margin.top - margin.bottom};
    if (box.width < 1 || box.height < 1) return false;
    if (r->pseudo) {
        int w = r->floating_geo.width < box.width ? r->floating_geo.width : box.width;
        int h = r->floating_geo.height < box.height ? r->floating_geo.height : box.height;
        box.x += (box.width - w) / 2; box.y += (box.height - h) / 2;
        box.width = w; box.height = h;
    }
    int width = box.width, height = box.height;
    view_adjust_size(v, &box.width, &box.height);
    box.width = fmin(box.width, width); box.height = fmin(box.height, height);
    r->bounds = box;
    if (memcmp(&v->pending, &box, sizeof(box))) view_move_resize(v, box);
    clip_content(r);
    return true;
}
static void place_leaf(struct tile *t, struct wlr_box box, bool hidden) {
    struct record *r = record_for(t->view), *active = group_visible(r), *other;
    t->box = box;
    wl_list_for_each(other, &records, link) {
        if (other != r && (!r->group || other->group != r->group)) continue;
        if (!available(other)) continue;
        set_hidden(other, hidden || other != active);
        if (!hidden && !configure(other, box)) set_hidden(other, true);
    }
}
static int minimum(struct tile *t, bool vertical) {
    if (!t || !count(t)) return 0;
    if (t->view) {
        struct record *r = group_visible(record_for(t->view));
        struct border margin = ssd_get_margin(r->view->ssd);
        int width = 1, height = 1;
        view_adjust_size(r->view, &width, &height);
        return vertical ? height + margin.top + margin.bottom
                        : width + margin.left + margin.right;
    }
    int a = minimum(t->a, vertical), b = minimum(t->b, vertical);
    if (!a || !b) return a + b;
    return t->vertical == vertical ? a + b + rc.gap : fmax(a, b);
}
static void hide_layout(struct tile *t) {
    if (!t) return;
    if (t->view) place_leaf(t, (struct wlr_box){0}, true);
    else { hide_layout(t->a); hide_layout(t->b); }
}
static void split_layout(struct tile *t, struct wlr_box box, bool place) {
    if (!t || !count(t)) return;
    if (wlr_box_empty(&box)) { if (place) hide_layout(t); return; }
    t->box = box;
    if (t->view) { if (place) place_leaf(t, box, wlr_box_empty(&box)); return; }
    if (!count(t->a)) { split_layout(t->b, box, place); return; }
    if (!count(t->b)) { split_layout(t->a, box, place); return; }
    int total = t->vertical ? box.height : box.width;
    int gap = fmin(rc.gap, fmax(0, total - 2));
    int extent = total - gap;
    int first = (int)(extent * t->ratio);
    if (first < 1) first = 1;
    if (first >= extent) first = extent - 1;
    int min_a = minimum(t->a, t->vertical), min_b = minimum(t->b, t->vertical);
    if (min_a + min_b <= extent)
        first = fmax(min_a, fmin(first, extent - min_b));
    struct wlr_box a = box, b = box;
    if (t->vertical) { a.height = first; b.y += first + gap; b.height = extent - first; }
    else { a.width = first; b.x += first + gap; b.width = extent - first; }
    split_layout(t->a, a, place); split_layout(t->b, b, place);
}
static bool layout_area(struct layout *l, struct wlr_box *area) {
    if (!output_is_usable(l->output)) return false;
    *area = output_usable_area_in_layout_coords(l->output);
    area->x += rc.gap; area->y += rc.gap; area->width -= 2 * rc.gap; area->height -= 2 * rc.gap;
    return area->width > 0 && area->height > 0;
}
static int column_width(struct tile *t, int area_width) {
    struct record *r = record_for(t->view);
    int width = r->width ? r->width : (area_width - rc.gap) / 2;
    if (count(t->layout->root) == 1) width = area_width;
    return fmin(area_width, fmax(fmax(width, 100), minimum(t, false)));
}
static void scroll_layout(struct tile *t, struct wlr_box area, double *x, struct layout *l) {
    if (!t || !count(t)) return;
    if (!t->view) { scroll_layout(t->a, area, x, l); scroll_layout(t->b, area, x, l); return; }
    int width = column_width(t, area.width);
    struct wlr_box box = {area.x + (int)(*x - l->scroll), area.y, width, area.height};
    /* Keep windows entirely within this output, never leaking onto a neighbour.
     * Offscreen columns are hidden until focused; edge columns remain full size. */
    bool hidden = box.x < area.x || box.x + box.width > area.x + area.width;
    place_leaf(t, box, hidden);
    *x += width + rc.gap;
}
static double column_position(struct tile *t, struct view *v, int area_width, double *x) {
    if (!t || !count(t)) return -1;
    if (t->view) {
        struct record *r = record_for(t->view), *active = record_for(v);
        double pos = *x;
        *x += column_width(t, area_width) + rc.gap;
        return t->view == v || (active && active->group && active->group == r->group) ? pos : -1;
    }
    double a = column_position(t->a, v, area_width, x);
    double b = column_position(t->b, v, area_width, x);
    return a >= 0 ? a : b;
}
static void arrange(void *unused) {
    (void)unused;
    idle = NULL;
    if (!enabled || arranging || server.input_mode != LAB_INPUT_STATE_PASSTHROUGH) return;
    arranging = true;
    struct view *v;
    struct record *r, *tmp;
    wl_list_for_each_reverse(v, &server.views, link) {
        if (!v->mapped || !output_is_usable(v->output)) continue;
        r = record_for(v);
        if (!r) {
            r = calloc(1, sizeof(*r));
            if (!r) continue;
            r->view = v; r->original = r->floating_geo = v->pending;
            r->original_sticky = v->visible_on_all_workspaces; r->original_layer = v->layer;
            r->floating = !eligible(v);
            wl_list_insert(records.prev, &r->link);
            struct record *focus = record_for(last_active);
            if (focus && focus->group && eligible(v) && !special(v)
                && focus->view->workspace == v->workspace && focus->view->output == v->output)
                r->group = focus->group;
        }
    }
    int arriving = 0;
    wl_list_for_each(r, &records, link)
        if (available(r) && !r->tile && !r->group && output_is_usable(r->view->output)) arriving++;
    wl_list_for_each_safe(r, tmp, &records, link) {
        v = r->view;
        if (!v->mapped && !v->minimized) { tiling_forget(v); continue; }
        /* A taskbar/application activation also takes a window out of storage. */
        if (!v->minimized) r->parked_order = 0;
        if (r->tile && (r->floating || r->scratch || r->tile->layout->output != v->output
            || r->tile->layout->workspace != v->workspace)) detach(r);
        /* Drop group membership when a window leaves the group's workspace/output. */
        bool follower = false;
        if (r->group) {
            struct record *other;
            wl_list_for_each(other, &records, link) {
                if (other != r && other->group == r->group && other->tile) {
                    if (other->view->output != v->output || other->view->workspace != v->workspace)
                        r->group = 0;
                    else follower = true;
                    break;
                }
            }
        }
        bool tiled = !r->floating && !r->scratch;
        if (v->auto_tiled != tiled) {
            v->auto_tiled = tiled; view_update_corner_clip(v);
            if (v->impl->notify_tiled) v->impl->notify_tiled(v);
        }
        if (r->group && server.active_view == v) {
            struct record *other;
            wl_list_for_each(other, &records, link)
                if (other->group == r->group) other->group_active = other == r;
        }
        if (available(r) && !r->tile && !follower && output_is_usable(v->output)) attach(r, arriving > 1);
        if (!available(r)) { set_hidden(r, false); clip_content(r); }
    }
    struct layout *l, *next;
    wl_list_for_each_safe(l, next, &layouts, link) {
        if (!l->root) { wl_list_remove(&l->link); free(l); continue; }
        struct wlr_box area;
        if (!layout_area(l, &area)) continue;
        if (!l->scrolling) split_layout(l->root, area, true);
        else {
            double x = 0;
            double pos = column_position(l->root, server.active_view, area.width, &x);
            struct record *focus = tile_owner(record_for(server.active_view));
            int width = focus && focus->tile ? column_width(focus->tile, area.width) : area.width;
            if (pos >= 0) {
                if (pos < l->scroll) l->scroll = pos;
                if (pos + width > l->scroll + area.width) l->scroll = pos + width - area.width;
            }
            double maximum = x - rc.gap - area.width;
            if (l->scroll > maximum) l->scroll = maximum;
            if (l->scroll < 0) l->scroll = 0;
            x = 0; scroll_layout(l->root, area, &x, l);
        }
    }
    if (server.active_view && record_for(server.active_view)) last_active = server.active_view;
    wl_list_for_each(r, &records, link) update_outline(r);
    arranging = false;
}
void tiling_schedule(void) {
    if (initialized && enabled && !arranging && !idle)
        idle = wl_event_loop_add_idle(server.wl_event_loop, arrange, NULL);
}
bool tiling_is_managed(struct view *v) { return enabled && v->auto_tiled; }
void tiling_forget(struct view *v) {
    if (!initialized) return;
    struct record *r = record_for(v);
    if (!r) return;
    detach(r); set_hidden(r, false);
    r->bounds = (struct wlr_box){0}; clip_content(r);
    if (r->outline) wlr_scene_node_destroy(&r->outline->node);
    v->auto_tiled = false; view_update_corner_clip(v);
    wl_list_remove(&r->link); free(r);
    if (last_active == v) last_active = NULL;
    tiling_schedule();
}
static void set_enabled(bool value) {
    if (enabled == value) return;
    enabled = value;
    if (value) { last_active = server.active_view; tiling_schedule(); return; }
    if (idle) { wl_event_source_remove(idle); idle = NULL; }
    struct record *r, *tmp;
    wl_list_for_each_safe(r, tmp, &records, link) {
        struct view *v = r->view;
        v->auto_tiled = false; view_update_corner_clip(v);
        if (v->impl->notify_tiled) v->impl->notify_tiled(v);
        set_hidden(r, false);
        if (r->scratch || r->parked_order) view_minimize(v, false);
        if (v->visible_on_all_workspaces != r->original_sticky) view_toggle_visible_on_all_workspaces(v);
        if (v->layer != r->original_layer) view_set_layer(v, r->original_layer);
        if (v->mapped && !special(v) && !r->floating) view_move_resize(v, r->original);
        tiling_forget(v);
    }
    struct layout *l, *next;
    wl_list_for_each_safe(l, next, &layouts, link) { wl_list_remove(&l->link); free(l); }
}
static void focus(struct view *v) {
    if (!v) return;
    struct record *r = record_for(v);
    if (r) set_hidden(r, false);
    desktop_focus_view(v, true);
    /* Resolve scroller position before warping to its newly visible rectangle. */
    if (idle) { wl_event_source_remove(idle); idle = NULL; }
    arrange(NULL);
    wlr_cursor_warp(server.seat.cursor, NULL, v->pending.x + v->pending.width / 2,
                    v->pending.y + v->pending.height / 2);
    cursor_update_focus();
}
static struct record *neighbour(struct view *v, char direction) {
    if (!v) return NULL;
    struct record *best = NULL, *r;
    double score = 1e30;
    struct record *self = tile_owner(record_for(v));
    bool scroll = self && self->tile && self->tile->layout->scrolling;
    if (scroll && (direction == 'l' || direction == 'r')) {
        double x = 0, mine = column_position(self->tile->layout->root, v, 500, &x);
        wl_list_for_each(r, &records, link) {
            if (!available(r) || !r->tile || r->tile->layout != self->tile->layout || r == self) continue;
            x = 0; double pos = column_position(r->tile->layout->root, r->view, 500, &x);
            double d = direction == 'r' ? pos - mine : mine - pos;
            if (d > 0 && d < score) { score = d; best = r; }
        }
        return best;
    }
    wl_list_for_each(r, &records, link) {
        struct view *other = r->view;
        if (other == v || !other->mapped || other->minimized || r->scratch || r->clipped
            || other->workspace != v->workspace) continue;
        double dx = other->pending.x + other->pending.width / 2.0 - v->pending.x - v->pending.width / 2.0;
        double dy = other->pending.y + other->pending.height / 2.0 - v->pending.y - v->pending.height / 2.0;
        double primary = direction == 'l' ? -dx : direction == 'r' ? dx : direction == 'u' ? -dy : dy;
        double secondary = direction == 'l' || direction == 'r' ? fabs(dy) : fabs(dx);
        if (primary > 1 && primary + 2 * secondary < score) { score = primary + 2 * secondary; best = r; }
    }
    return best;
}
static void swap(struct record *a, struct record *b) {
    a = tile_owner(a); b = tile_owner(b);
    if (!a || !b || !a->tile || !b->tile || a == b) return;
    struct tile *t = a->tile;
    a->tile = b->tile; b->tile = t;
    a->tile->view = a->view; b->tile->view = b->view;
    view_set_output(a->view, a->tile->layout->output);
    view_set_output(b->view, b->tile->layout->output);
}
static void resize_tile(struct record *r, bool vertical, int delta) {
    r = tile_owner(r);
    if (!r || !r->tile) return;
    struct tile *t = r->tile;
    if (t->layout->scrolling) {
        if (!vertical) r->width = fmax(150, (r->width ? r->width : t->box.width) + delta);
        return;
    }
    while (t->parent && t->parent->vertical != vertical) t = t->parent;
    if (!t->parent) return;
    struct tile *p = t->parent;
    double extent = vertical ? p->box.height : p->box.width;
    if (extent <= 0) return;
    p->ratio += (p->a == t ? delta : -delta) / extent;
    p->ratio = fmax(.1, fmin(.9, p->ratio));
}
void tiling_action(struct view *v, const char *command) {
    if (!enabled || !command || (server.session_lock_manager && server.session_lock_manager->locked)) return;
    if (idle) { wl_event_source_remove(idle); idle = NULL; }
    arrange(NULL);
    if (!v) v = server.active_view;
    struct record *r = record_for(v);
    char op[32] = {0}, arg[32] = {0}; int amount = 0;
    sscanf(command, "%31s %31s %d", op, arg, &amount);
    if (!strcmp(op, "activate")) {
        struct view *other;
        unsigned long id = strtoul(arg, NULL, 10);
        wl_list_for_each(other, &server.views, link)
            if (other->creation_id == id) { focus(other); break; }
    } else if (!strcmp(op, "restore-parked")) {
        struct record *latest = NULL, *other;
        wl_list_for_each(other, &records, link)
            if (other->parked_order && other->view->minimized
                && (!latest || other->parked_order > latest->parked_order)) latest = other;
        if (latest) {
            latest->parked_order = 0;
            if (!latest->view->visible_on_all_workspaces)
                workspaces_switch_to(latest->view->workspace, true);
            focus(latest->view);
        }
    } else if (!strcmp(op, "scratch-show")) {
        bool show = true; struct record *other;
        wl_list_for_each(other, &records, link) if (other->scratch && other->scratch_visible) show = false;
        wl_list_for_each(other, &records, link) if (other->scratch) {
            other->scratch_visible = show;
            if (show) view_move_to_workspace(other->view, server.workspaces.current);
            view_minimize(other->view, !show);
            if (show) focus(other->view);
        }
    } else if (!strcmp(op, "close-all")) {
        struct view *other, *next;
        wl_list_for_each_safe(other, next, &server.views, link) if (other->mapped) view_close(other);
    } else if (!strcmp(op, "workspace") || !strcmp(op, "send") || !strcmp(op, "send-silent")) {
        struct workspace *w = !strcmp(arg, "previous") ? server.workspaces.last
            : workspaces_find(server.workspaces.current, arg, true);
        if (w) {
            if (strcmp(op, "workspace") && v) view_move_to_workspace(v, w);
            if (strcmp(op, "send-silent")) workspaces_switch_to(w, true);
        }
    } else if (!strcmp(op, "monitor") || !strcmp(op, "workspace-monitor")) {
        struct output *current = v ? v->output : output_nearest_to_cursor();
        enum lab_edge direction = !strcmp(arg, "l") || !strcmp(arg, "previous") ? LAB_EDGE_LEFT
            : !strcmp(arg, "u") ? LAB_EDGE_TOP : !strcmp(arg, "d") ? LAB_EDGE_BOTTOM : LAB_EDGE_RIGHT;
        struct output *output = output_get_adjacent(current, direction, true);
        if (output_is_usable(output)) {
            if (!strcmp(op, "workspace-monitor")) {
                struct view *other;
                wl_list_for_each(other, &server.views, link)
                    if (other->output == current && other->workspace == server.workspaces.current)
                        view_move_to_output(other, output);
            }
            desktop_focus_output(output);
        }
    } else if (!v || !r) { /* no window selected */
    } else if (!strcmp(op, "focus") || !strcmp(op, "swap") || !strcmp(op, "group-move")) {
        struct record *other = neighbour(v, arg[0]);
        if (other) {
            if (!strcmp(op, "focus")) focus(group_visible(other)->view);
            else if (!strcmp(op, "swap")) swap(r, other);
            else {
                if (!other->group) other->group = next_group++;
                detach(r); r->group = other->group; r->floating = false;
            }
        }
    } else if (!strcmp(op, "float") || !strcmp(op, "pop")) {
        r->group = 0;
        r->floating = !r->floating;
        if (!strcmp(op, "pop")) {
            view_toggle_visible_on_all_workspaces(v);
            r->floating = v->visible_on_all_workspaces;
        }
        v->auto_tiled = !r->floating; view_update_corner_clip(v);
        if (v->impl->notify_tiled) v->impl->notify_tiled(v);
        if (r->floating) { detach(r); set_hidden(r, false); view_move_resize(v, r->floating_geo); }
        else { r->floating_geo = v->pending; view_set_untiled(v); }
    } else if (!strcmp(op, "split")) {
        struct record *owner = tile_owner(r);
        if (owner->tile && owner->tile->parent) owner->tile->parent->vertical = !owner->tile->parent->vertical;
    } else if (!strcmp(op, "layout")) {
        struct layout *l = layout_for(v); if (l) l->scrolling = !l->scrolling;
    } else if (!strcmp(op, "pseudo")) r->pseudo = !r->pseudo;
    else if (!strcmp(op, "width-save")) saved_width = v->pending.width;
    else if (!strcmp(op, "width-restore") && saved_width) {
        if (r->floating) view_resize_relative(v, 0, saved_width - v->pending.width, 0, 0);
        else resize_tile(r, false, saved_width - v->pending.width);
    } else if (!strcmp(op, "resize")) {
        if (amount > 500) amount = 500;
        if (amount < -500) amount = -500;
        if (r->floating) view_resize_relative(v, 0, arg[0] == 'x' ? amount : 0, 0, arg[0] == 'y' ? amount : 0);
        else resize_tile(r, arg[0] == 'y', amount);
    } else if (!strcmp(op, "fullscreen")) view_toggle_fullscreen(v);
    else if (!strcmp(op, "maximize") || !strcmp(op, "tiled-fullscreen")) view_toggle_maximize(v, VIEW_AXIS_BOTH);
    else if (!strcmp(op, "close")) view_close(v);
    else if (!strcmp(op, "park")) {
        /* Minimize the whole dialog hierarchy, retaining tile, workspace,
         * output and floating/fullscreen state. Never terminate a parked app. */
        struct view *root = v->impl->get_root ? v->impl->get_root(v) : v;
        struct record *target = record_for(root ? root : v);
        if (target && !target->view->minimized) {
            target->parked_order = next_parked_order++;
            view_minimize(target->view, true);
        }
    }
    else if (!strcmp(op, "scratch-send")) {
        detach(r); r->group = 0; r->scratch = true; r->scratch_visible = false; v->auto_tiled = false; view_update_corner_clip(v);
        if (v->impl->notify_tiled) v->impl->notify_tiled(v);
        view_minimize(v, true);
    } else if (!strcmp(op, "group")) {
        if (r->group) {
            unsigned old = r->group; struct record *other;
            wl_list_for_each(other, &records, link) if (other->group == old) { other->group = 0; set_hidden(other, false); }
        } else r->group = next_group++;
    } else if (!strcmp(op, "ungroup")) {
        r->group = 0; set_hidden(r, false);
    } else if (!strcmp(op, "group-next") || !strcmp(op, "group-prev") || !strcmp(op, "group-index")) {
        struct record *members[256], *other; int n = 0, index = 0;
        wl_list_for_each(other, &records, link) if (r->group && other->group == r->group && available(other) && n < 256) {
            if (other == r) index = n;
            members[n++] = other;
        }
        if (n) {
            if (!strcmp(op, "group-index")) index = atoi(arg) - 1;
            else index = (index + (!strcmp(op, "group-next") ? 1 : n - 1)) % n;
            if (index >= 0 && index < n) focus(members[index]->view);
        }
    }
    tiling_schedule();
}
/* The split whose divider is this tile's left/top (before) or right/bottom
 * (after) edge. */
static struct tile *edge_split(struct tile *t, bool vertical, bool after) {
    for (; t->parent; t = t->parent) {
        struct tile *p = t->parent;
        if (p->vertical == vertical && (after ? p->a : p->b) == t && count(p->a) && count(p->b)) return p;
    }
    return NULL;
}
static void move_divider(struct tile *p, int edge, bool after) {
    int start = p->vertical ? p->box.y : p->box.x;
    int total = p->vertical ? p->box.height : p->box.width;
    int gap = fmin(rc.gap, fmax(0, total - 2));
    int extent = total - gap;
    if (extent <= 0) return;
    int first = after ? edge - start : edge - start - gap;
    p->ratio = fmax(.05, fmin(.95, (double)first / extent));
}
/* Mouse resize of a tile moves the divider under the dragged edge, and the
 * neighbouring tiles follow while the pointer moves. */
bool tiling_resize_motion(struct view *v, double dx, double dy) {
    struct record *r = initialized ? tile_owner(record_for(v)) : NULL;
    if (!enabled || !r || !r->tile || special(v) || r->tile->layout->scrolling) return false;
    struct border margin = ssd_get_margin(v->ssd);
    struct wlr_box grab = server.grab_box;
    enum lab_edge edges = server.resize_edges;
    struct tile *p;
    if ((edges & LAB_EDGE_LEFT) && (p = edge_split(r->tile, false, false)))
        move_divider(p, grab.x - margin.left + (int)dx, false);
    else if ((edges & LAB_EDGE_RIGHT) && (p = edge_split(r->tile, false, true)))
        move_divider(p, grab.x + grab.width + margin.right + (int)dx, true);
    if ((edges & LAB_EDGE_TOP) && (p = edge_split(r->tile, true, false)))
        move_divider(p, grab.y - margin.top + (int)dy, false);
    else if ((edges & LAB_EDGE_BOTTOM) && (p = edge_split(r->tile, true, true)))
        move_divider(p, grab.y + grab.height + margin.bottom + (int)dy, true);
    struct layout *l = r->tile->layout;
    struct wlr_box area;
    if (layout_area(l, &area)) split_layout(l->root, area, true);
    return true;
}
/* The split whose gap between its two halves contains (x, y). */
static struct tile *divider_in(struct tile *t, double x, double y) {
    if (!t || t->view || !count(t)) return NULL;
    if (!count(t->a)) return divider_in(t->b, x, y);
    if (!count(t->b)) return divider_in(t->a, x, y);
    struct wlr_box a = t->a->box, b = t->b->box, gap = t->box;
    if (t->vertical) { gap.y = a.y + a.height; gap.height = b.y - gap.y; }
    else { gap.x = a.x + a.width; gap.width = b.x - gap.x; }
    if (!wlr_box_empty(&gap) && wlr_box_contains_point(&gap, x, y)) return t;
    struct tile *inner = divider_in(t->a, x, y);
    return inner ? inner : divider_in(t->b, x, y);
}
static struct tile *divider_at(double x, double y) {
    if (!initialized || !enabled || rc.gap <= 0
        || (server.session_lock_manager && server.session_lock_manager->locked)) return NULL;
    struct layout *l;
    wl_list_for_each(l, &layouts, link) {
        if (l->scrolling || l->workspace != server.workspaces.current || !output_is_usable(l->output)) continue;
        struct wlr_box area = output_usable_area_in_layout_coords(l->output);
        if (!wlr_box_contains_point(&area, x, y)) continue;
        return divider_in(l->root, x, y);
    }
    return NULL;
}
static struct tile *leaf_at(struct tile *t, double x, double y) {
    if (!t || !count(t)) return NULL;
    if (t->view) return wlr_box_contains_point(&t->box, x, y) ? t : NULL;
    struct tile *a = leaf_at(t->a, x, y);
    return a ? a : leaf_at(t->b, x, y);
}
/* The gap between two tiles is a handle for the divider there. */
enum lab_edge tiling_divider_edge(double x, double y) {
    struct tile *p = divider_at(x, y);
    return !p ? LAB_EDGE_NONE : p->vertical ? LAB_EDGE_BOTTOM : LAB_EDGE_RIGHT;
}
bool tiling_begin_divider_drag(double x, double y) {
    if (server.input_mode != LAB_INPUT_STATE_PASSTHROUGH) return false;
    struct tile *p = divider_at(x, y);
    if (!p) return false;
    struct wlr_box a = p->a->box;
    struct tile *leaf = p->vertical ? leaf_at(p->a, x, a.y + a.height - 1) : leaf_at(p->a, a.x + a.width - 1, y);
    struct record *r = leaf ? group_visible(record_for(leaf->view)) : NULL;
    if (!r) return false;
    struct view *v = r->view;
    enum lab_edge edges = p->vertical ? LAB_EDGE_BOTTOM : LAB_EDGE_RIGHT;
    server.grabbed_view = v;
    server.grabbed_view_snap_to_output = false;
    server.grab_x = x; server.grab_y = y;
    server.grab_box = v->current;
    server.resize_edges = edges;
    interactive_begin(v, LAB_INPUT_STATE_RESIZE, edges);
    if (server.input_mode == LAB_INPUT_STATE_RESIZE) return true;
    server.grabbed_view = NULL;
    return false;
}
bool tiling_drag_finish(struct view *v) {
    struct record *r = initialized ? record_for(v) : NULL;
    if (!enabled || !r || !r->tile || special(v)) return false;
    if (server.input_mode == LAB_INPUT_STATE_RESIZE) {
        /* Split tiles were resized live (tiling_resize_motion). */
        if (r->tile->layout->scrolling)
            resize_tile(r, false, v->pending.width - server.grab_box.width);
    } else {
        struct output *output = output_nearest_to_cursor();
        if (output_is_usable(output) && output != v->output) { detach(r); view_set_output(v, output); }
        else {
            struct record *other;
            wl_list_for_each(other, &records, link) {
                if (other == r || !other->tile || !available(other) || other->view->workspace != v->workspace) continue;
                struct wlr_box b = other->tile->box;
                if (wlr_box_contains_point(&b, server.seat.cursor->x, server.seat.cursor->y)) { swap(r, other); break; }
            }
        }
    }
    tiling_schedule(); return true;
}
/* PlaceOnOutput. Boxes are view->pending style (client area without server
 * decorations); x/y are relative to the output's top-left corner, as in the
 * "place" of the windows reply. The frame is kept inside the usable area. */
static int clamp_int(int value, int low, int high) { return value > high ? high : value < low ? low : value; }
void tiling_place_on_output(struct view *v, struct output *o, const struct wlr_box *place, bool maximize) {
    if (!v || !output_is_usable(o) || view_has_strut_partial(v)) return;
    struct wlr_box full, usable = output_usable_area_in_layout_coords(o);
    wlr_output_layout_get_box(server.output_layout, o->wlr_output, &full);
    if (wlr_box_empty(&usable) || wlr_box_empty(&full)) return;
    struct record *r = initialized ? record_for(v) : NULL;
    /* Windows tiling arranges (or will on its next pass) only change output. */
    bool tiles = initialized && enabled && !special(v) && (r ? !r->floating && !r->scratch : eligible(v));
    if (tiles && r && v->auto_tiled) {
        if (v->output != o) { detach(r); view_set_output(v, o); }
        tiling_schedule(); return;
    }
    struct wlr_box before = v->pending;
    view_set_fullscreen(v, false);
    view_maximize(v, VIEW_AXIS_NONE);
    view_set_shade(v, false);
    if (v->tiled || v->tiled_region || v->tiled_region_evacuate) view_set_untiled(v);
    int width = place->width > 0 ? place->width : v->pending.width > 0 ? v->pending.width : before.width;
    int height = place->height > 0 ? place->height : v->pending.height > 0 ? v->pending.height : before.height;
    struct border margin = ssd_get_margin(v->ssd);
    int room_w = usable.width - margin.left - margin.right, room_h = usable.height - margin.top - margin.bottom;
    if (width < 1 || height < 1 || room_w < 1 || room_h < 1) return;
    width = width < room_w ? width : room_w; height = height < room_h ? height : room_h;
    struct wlr_box box = {
        clamp_int(full.x + place->x, usable.x + margin.left, usable.x + usable.width - margin.right - width),
        clamp_int(full.y + place->y, usable.y + margin.top, usable.y + usable.height - margin.bottom - height),
        width, height};
    view_set_output(v, o);
    view_move_resize(v, box);
    if (maximize && !tiles) view_maximize(v, VIEW_AXIS_BOTH);
    tiling_schedule();
}
/* Length of the valid UTF-8 sequence at p, 0 when invalid (never reads past a NUL). */
static size_t utf8_length(const unsigned char *p) {
    if (p[0] < 0x80) return 1;
    size_t n; unsigned char low = 0x80, high = 0xbf;
    if (p[0] >= 0xc2 && p[0] <= 0xdf) n = 2;
    else if (p[0] >= 0xe0 && p[0] <= 0xef) { n = 3; if (p[0] == 0xe0) low = 0xa0; if (p[0] == 0xed) high = 0x9f; }
    else if (p[0] >= 0xf0 && p[0] <= 0xf4) { n = 4; if (p[0] == 0xf0) low = 0x90; if (p[0] == 0xf4) high = 0x8f; }
    else return 0;
    if (p[1] < low || p[1] > high) return 0;
    for (size_t i = 2; i < n; i++) if (p[i] < 0x80 || p[i] > 0xbf) return 0;
    return n;
}
/* A JSON string of at most max bytes of UTF-8, cut on a character boundary;
 * invalid bytes become U+FFFD. */
static void put_string(FILE *stream, const char *text, size_t max) {
    const unsigned char *p = (const unsigned char *)(text ? text : "");
    size_t used = 0;
    fputc('"', stream);
    while (*p) {
        size_t n = utf8_length(p);
        if (used + (n ? n : 3) > max) break;
        used += n ? n : 3;
        if (!n) { fputs("\\ufffd", stream); p++; continue; }
        if (*p == '"' || *p == '\\') fprintf(stream, "\\%c", *p);
        else if (*p < 0x20) fprintf(stream, "\\u%04x", *p);
        else fwrite(p, 1, n, stream);
        p += n;
    }
    fputc('"', stream);
}
/* Where the window returns to when restored, if known on its output. */
static struct wlr_box natural_place(struct view *v, struct record *r) {
    struct wlr_box box = v->pending, full = {0}, saved = {0}, overlap;
    if (output_is_usable(v->output)) wlr_output_layout_get_box(server.output_layout, v->output->wlr_output, &full);
    if (v->auto_tiled && r) saved = r->original;
    else if (!view_is_floating(v)) saved = v->natural_geometry;
    if (!wlr_box_empty(&saved) && (wlr_box_empty(&full) || wlr_box_intersection(&overlap, &saved, &full))) box = saved;
    box.x -= full.x; box.y -= full.y;
    return box;
}
static const char *workspace_of(struct view *v) {
    return v->workspace && v->workspace->name ? v->workspace->name : "";
}
static bool view_is_xwayland(struct view *v) {
#if HAVE_XWAYLAND
    return v->type == LAB_XWAYLAND_VIEW;
#else
    (void)v; return false;
#endif
}
static void put_windows(FILE *stream, bool titles) {
    struct view *v; bool first = true;
    wl_list_for_each(v, &server.views, link) {
        if (!v->mapped && !v->minimized) continue;
        struct record *r = record_for(v);
        struct wlr_box area = output_is_usable(v->output) ? output_usable_area_in_layout_coords(v->output) : (struct wlr_box){0};
        bool outlined = r && r->outline && r->outline->node.enabled && v->scene_tree->node.enabled;
        fprintf(stream, "%s{\"id\":%lu,\"active\":%s,\"tiled\":%s,\"visible\":%s,\"output\":%lu,\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d,\"fullscreen\":%s,\"minimized\":%s,\"outlined\":%s,\"parked\":%s,\"current\":{\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d},\"workarea\":{\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
            first ? "" : ",", (unsigned long)v->creation_id, server.active_view == v ? "true" : "false",
            v->auto_tiled ? "true" : "false", v->scene_tree->node.enabled ? "true" : "false",
            (unsigned long)(v->output ? v->output->id_bit : 0), v->pending.x, v->pending.y, v->pending.width, v->pending.height,
            v->fullscreen ? "true" : "false", v->minimized ? "true" : "false", outlined ? "true" : "false", r && r->parked_order ? "true" : "false",
            v->current.x, v->current.y, v->current.width, v->current.height,
            area.x, area.y, area.width, area.height); first = false;
        struct wlr_box place = natural_place(v, r);
        fputs(",\"app_id\":", stream); put_string(stream, v->app_id, 128);
        fputs(",\"title\":", stream); put_string(stream, titles ? v->title : "", 96);
        fprintf(stream, ",\"type_normal\":%s,\"output_name\":", v->impl->contains_window_type && v->impl->contains_window_type(v, LAB_WINDOW_TYPE_NORMAL) ? "true" : "false");
        put_string(stream, output_is_usable(v->output) ? v->output->wlr_output->name : "", 128);
        fprintf(stream, ",\"maximized\":%s,\"place\":{\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d},\"workspace\":",
            v->maximized == VIEW_AXIS_BOTH ? "true" : "false", place.x, place.y, place.width, place.height);
        put_string(stream, workspace_of(v), 128);
        /* The client's process (X11: _NET_WM_PID), 0 when unknown */
        pid_t pid = v->impl->get_pid ? v->impl->get_pid(v) : -1;
        fprintf(stream, ",\"wants_attention\":%s,\"pid\":%ld,\"xwayland\":%s}", v->wants_attention ? "true" : "false",
            (long)(pid > 0 ? pid : 0), view_is_xwayland(v) ? "true" : "false");
    }
}
/* A window moves to another output (view_send_to_output): the boxes it gets
 * back when it floats again or tiling turns off move along. */
void tiling_output_changed(struct view *v, struct output *from, struct output *to) {
    struct record *r = initialized ? record_for(v) : NULL;
    if (!r) return;
    r->original = view_box_for_output(v, r->original, from, to);
    r->floating_geo = view_box_for_output(v, r->floating_geo, from, to);
    if (r->tile) detach(r);
}
/* "move-window <id>": start a sticky move of the window with that "id" (creation_id). */
static const char *move_window(const char *argument) {
    if (*argument < '0' || *argument > '9') return "No such window.";
    char *end; errno = 0;
    unsigned long long id = strtoull(argument, &end, 10);
    if (errno || *end) return "No such window.";
    struct view *v;
    wl_list_for_each(v, &server.views, link) {
        if (v->creation_id != id) continue;
        const char *refusal = interactive_move_window(v);
        return refusal ? refusal : "";
    }
    return "No such window.";
}
/*
 * "send-window <id> <workspace>": move the window with that "id" (creation_id)
 * to the workspace (its name, the rest of the line; or its 1-based number),
 * switch to that workspace and focus the window. Works with tiling off.
 */
static const char *send_window(const char *argument) {
    if (*argument < '0' || *argument > '9') return "No such window.";
    char *end; errno = 0;
    unsigned long long id = strtoull(argument, &end, 10);
    if (errno || *end != ' ') return *end ? "No such window." : "No such workspace.";
    const char *name = end + 1;
    if (!*name) return "No such workspace.";
    struct view *v, *found = NULL;
    wl_list_for_each(v, &server.views, link) {
        if (v->creation_id == id && (v->mapped || v->minimized)) { found = v; break; }
    }
    if (!found) return "No such window.";
    /* An exact name first: a workspace named "3" need not be the third. */
    struct workspace *target = NULL, *w;
    wl_list_for_each(w, &server.workspaces.all, link) {
        if (!strcmp(w->name, name)) { target = w; break; }
    }
    if (!target) target = workspace_find_by_name(name);
    if (!target) return "No such workspace.";
    view_move_to_workspace(found, target);
    workspaces_switch_to(target, /*update_focus*/ false);
    desktop_focus_view(found, /*raise*/ true);
    return "";
}
/*
 * "send-window-output <id> <output>": move the window with that "id"
 * (creation_id) to the output with that connector name ("output_name" of the
 * windows reply) and focus it, keeping its state (view_send_to_output).
 * A minimized window is restored. Its own output: nothing happens.
 */
static const char *send_window_output(const char *argument) {
    if (*argument < '0' || *argument > '9') return "No such window.";
    char *end; errno = 0;
    unsigned long long id = strtoull(argument, &end, 10);
    if (errno || *end != ' ') return *end ? "No such window." : "No such output.";
    const char *name = end + 1;
    if (!*name) return "No such output.";
    struct view *v, *found = NULL;
    wl_list_for_each(v, &server.views, link) {
        if (v->creation_id == id && (v->mapped || v->minimized)) { found = v; break; }
    }
    if (!found) return "No such window.";
    struct output *output = output_from_name(name);
    if (!output_is_usable(output)) return "No such output.";
    if (found->output == output) return "";
    if (!view_send_to_output(found, output)) return "No such output.";
    desktop_focus_view(found, /*raise*/ true);
    return "";
}
/*
 * "icon <size> <app id>": the window's own icon for the dock, which knows
 * only app ids (the window-list protocols carry no icons). The icon is the
 * one labwc keeps for its titlebar: _NET_WM_ICON of X11 windows,
 * xdg_toplevel_icon_v1 of Wayland ones (view->icon). The active window of
 * that app id first, else the topmost one that has an icon. Its best image
 * for <size> pixels (the smallest at least that big, else the largest),
 * scaled down to fit <size>, as a base64 PNG; smaller when the reply would
 * not fit a datagram. "icon":null when no window of that app id has one.
 */
struct png_out { unsigned char *data; size_t length, capacity; };
static cairo_status_t png_write(void *closure, const unsigned char *bytes, unsigned int length) {
    struct png_out *out = closure;
    if (out->length + length > out->capacity) {
        size_t capacity = out->capacity ? out->capacity : 4096;
        while (capacity < out->length + length) capacity *= 2;
        unsigned char *grown = realloc(out->data, capacity);
        if (!grown) return CAIRO_STATUS_WRITE_ERROR;
        out->data = grown; out->capacity = capacity;
    }
    memcpy(out->data + out->length, bytes, length); out->length += length;
    return CAIRO_STATUS_SUCCESS;
}
static bool view_has_icon(struct view *v) {
    return v->app_id && (v->icon.buffers.size || (v->icon.name && *v->icon.name));
}
static struct view *icon_view(const char *app_id) {
    struct view *active = server.active_view, *v;
    if (active && view_has_icon(active) && !strcmp(active->app_id, app_id)) return active;
    wl_list_for_each(v, &server.views, link)
        if (view_has_icon(v) && !strcmp(v->app_id, app_id)) return v;
    return NULL;
}
/* PNG of `buffer` fitted into size x size (never enlarged); false on failure. */
static bool icon_png(struct lab_data_buffer *buffer, int size, struct png_out *out, int *width, int *height) {
    int w = cairo_image_surface_get_width(buffer->surface), h = cairo_image_surface_get_height(buffer->surface);
    if (w <= 0 || h <= 0) return false;
    double scale = fmin(1.0, fmin((double)size / w, (double)size / h));
    *width = fmax(1, round(w * scale)); *height = fmax(1, round(h * scale));
    cairo_surface_t *surface = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, *width, *height);
    cairo_t *cairo = cairo_create(surface);
    cairo_scale(cairo, (double)*width / w, (double)*height / h);
    cairo_set_source_surface(cairo, buffer->surface, 0, 0);
    cairo_pattern_set_filter(cairo_get_source(cairo), CAIRO_FILTER_GOOD);
    cairo_set_operator(cairo, CAIRO_OPERATOR_SOURCE);
    cairo_paint(cairo);
    cairo_destroy(cairo);
    cairo_surface_flush(surface);
    out->length = 0;
    bool ok = cairo_surface_status(surface) == CAIRO_STATUS_SUCCESS
        && cairo_surface_write_to_png_stream(surface, png_write, out) == CAIRO_STATUS_SUCCESS;
    cairo_surface_destroy(surface);
    return ok && out->length;
}
static void put_base64(FILE *stream, const unsigned char *data, size_t length) {
    static const char alphabet[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for (size_t i = 0; i < length; i += 3) {
        uint32_t chunk = (uint32_t)data[i] << 16 | (i + 1 < length ? (uint32_t)data[i + 1] << 8 : 0)
            | (i + 2 < length ? data[i + 2] : 0);
        fputc(alphabet[chunk >> 18 & 63], stream); fputc(alphabet[chunk >> 12 & 63], stream);
        fputc(i + 1 < length ? alphabet[chunk >> 6 & 63] : '=', stream);
        fputc(i + 2 < length ? alphabet[chunk & 63] : '=', stream);
    }
}
/* The largest base64 PNG put in a reply (the whole reply must stay under 60000 bytes). */
#define ICON_PNG_LIMIT 45000
static void put_icon(FILE *stream, const char *app_id, int size) {
    struct view *v = icon_view(app_id);
    if (!v) { fputs("null", stream); return; }
    struct lab_data_buffer **item, *best = NULL;
    wl_array_for_each(item, &v->icon.buffers) {
        int w = (*item)->base.width;
        int best_w = best ? best->base.width : 0;
        /* The smallest one at least `size` wide, else the largest. */
        bool better = !best || (w >= size ? best_w < size || w < best_w : best_w < size && w > best_w);
        if (better) best = *item;
    }
    fputs("{\"name\":", stream);
    put_string(stream, v->icon.name, 200);
    struct png_out png = {0};
    int width = 0, height = 0;
    bool encoded = false;
    for (int fit = size; best && fit >= 16 && !encoded; fit /= 2)
        encoded = icon_png(best, fit, &png, &width, &height) && (png.length + 2) / 3 * 4 <= ICON_PNG_LIMIT;
    /* FNV-1a of the PNG: the dock redraws only when the icon changed. */
    uint64_t key = 14695981039346656037ULL;
    for (size_t i = 0; encoded && i < png.length; i++) key = (key ^ png.data[i]) * 1099511628211ULL;
    fprintf(stream, ",\"window\":%lu,\"width\":%d,\"height\":%d,\"key\":\"%016llx\",\"png\":\"",
        (unsigned long)v->creation_id, encoded ? width : 0, encoded ? height : 0,
        encoded ? (unsigned long long)key : 0ULL);
    if (encoded) put_base64(stream, png.data, png.length);
    fputs("\"}", stream);
    free(png.data);
}
/* The size and app id of an "icon <size> <app id>" request, false if malformed. */
static bool icon_request(const char *argument, int *size, const char **app_id) {
    if (*argument < '1' || *argument > '9') return false;
    char *end; errno = 0;
    long value = strtol(argument, &end, 10);
    if (errno || *end != ' ' || !end[1] || value < 16 || value > 256) return false;
    *size = value; *app_id = end + 1;
    return true;
}
static int control(int fd, uint32_t mask, void *data) {
    (void)mask; (void)data;
    struct sockaddr_un peer;
    char request[256], ancillary[CMSG_SPACE(sizeof(struct ucred))];
    struct iovec io = {request, sizeof(request) - 1};
    struct msghdr msg = {.msg_name=&peer, .msg_namelen=sizeof(peer), .msg_iov=&io, .msg_iovlen=1,
        .msg_control=ancillary, .msg_controllen=sizeof(ancillary)};
    ssize_t n = recvmsg(fd, &msg, MSG_DONTWAIT);
    if (n <= 0 || (msg.msg_flags & (MSG_TRUNC | MSG_CTRUNC))) return 0;
    bool authorized = false;
    for (struct cmsghdr *c = CMSG_FIRSTHDR(&msg); c; c = CMSG_NXTHDR(&msg, c))
        if (c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_CREDENTIALS)
            authorized = ((struct ucred *)CMSG_DATA(c))->uid == getuid();
    if (!authorized) return 0;
    request[n] = 0;
    bool locked = server.session_lock_manager && server.session_lock_manager->locked;
    const char *error = "";
    if (!strcmp(request, "status") || !strcmp(request, "windows")) { }
    /* Also while locked, as output management: a projector plugged in then
     * shows its source's lock screen. */
    else if (!strncmp(request, "mirror-output ", 14)) error = output_mirror_request(request + 14);
    else if (locked) error = "The session is locked.";
    else if (!strncmp(request, "capture-output ", 15)) { /* Read-only lookup below. */ }
    else if (!strcmp(request, "modifiers")) { /* Read-only, below. */ }
    else if (!strncmp(request, "icon ", 5)) {
        int size; const char *app_id;
        if (!icon_request(request + 5, &size, &app_id)) error = "Invalid icon request.";
    }
    else if (!strncmp(request, "move-window ", 12)) error = move_window(request + 12);
    else if (!strncmp(request, "send-window-output ", 19)) error = send_window_output(request + 19);
    else if (!strncmp(request, "send-window ", 12)) error = send_window(request + 12);
    else if (!strcmp(request, "enable")) set_enabled(true);
    else if (!strcmp(request, "disable")) set_enabled(false);
    else if (!strcmp(request, "outline on") || !strcmp(request, "outline off")) {
        outline_enabled = !strcmp(request, "outline on"); tiling_schedule();
    } else if (!strncmp(request, "outline-color ", 14)) {
        char output[128], extra; unsigned red, green, blue;
        if (sscanf(request + 14, "%127s %u %u %u %c", output, &red, &green, &blue, &extra) != 4
            || red > 255 || green > 255 || blue > 255) error = "Invalid outline color.";
        else {
            size_t i = 0;
            while (i < outline_color_count && strcmp(outline_colors[i].output, output)) i++;
            if (i == 64) error = "Too many output colors.";
            else {
                if (i == outline_color_count) outline_color_count++;
                strcpy(outline_colors[i].output, output);
                float rgba[] = {red / 255.f, green / 255.f, blue / 255.f, 1.f};
                memcpy(outline_colors[i].rgba, rgba, sizeof(rgba)); tiling_schedule();
            }
        }
    }
    else if (!strncmp(request, "action ", 7)) tiling_action(NULL, request + 7);
    else error = "Unknown tiling request.";
    char *text = NULL; size_t length = 0;
    /* Too long a reply is dropped: retry once without titles. */
    for (int titles = 1; titles >= 0; titles--) {
        free(text); text = NULL; length = 0;
        FILE *stream = open_memstream(&text, &length);
        if (!stream) return 0;
        fprintf(stream, "{\"version\":1,\"ready\":true,\"compositor_pid\":%ld,\"enabled\":%s,\"parking_supported\":true,\"tile_bounds_supported\":true,\"outline_supported\":true,\"outline_enabled\":%s,\"error\":\"%s\",\"windows\":[", (long)getpid(), enabled ? "true" : "false", outline_enabled ? "true" : "false", error);
        if (!strcmp(request, "windows") && !locked) put_windows(stream, titles);
        fputs("],\"capture_output_supported\":true,\"capture_output\":", stream);
        struct wlr_box capture_box = {0};
        if (!locked && !strncmp(request, "capture-output ", 15)) {
            struct view *v;
            wl_list_for_each(v, &server.views, link) {
                const char *identifier = foreign_toplevel_identifier(v->foreign_toplevel);
                if (identifier && !strcmp(identifier, request + 15) && output_is_usable(v->output)) {
                    wlr_output_layout_get_box(server.output_layout, v->output->wlr_output, &capture_box);
                    break;
                }
            }
        }
        if (capture_box.width > 0 && capture_box.height > 0) {
            fprintf(stream, "{\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}",
                capture_box.x, capture_box.y, capture_box.width, capture_box.height);
        } else fputs("null", stream);
        /* "modifiers": the keyboard modifiers held now (all keyboards, as for
         * mousebinds). The dock never has keyboard focus, so it cannot see
         * Shift for fine volume steps by itself. */
        fputs(",\"modifiers_supported\":true,\"modifiers\":", stream);
        if (!locked && !strcmp(request, "modifiers")) {
            uint32_t mods = keyboard_get_all_modifiers(&server.seat);
            fprintf(stream, "{\"shift\":%s,\"ctrl\":%s,\"alt\":%s,\"logo\":%s}",
                mods & WLR_MODIFIER_SHIFT ? "true" : "false", mods & WLR_MODIFIER_CTRL ? "true" : "false",
                mods & WLR_MODIFIER_ALT ? "true" : "false", mods & WLR_MODIFIER_LOGO ? "true" : "false");
        } else fputs("null", stream);
        /* "icon": a window's own icon (put_icon); null in every other reply. */
        fputs(",\"icon_supported\":true,\"icon\":", stream);
        int icon_size; const char *icon_app_id;
        if (!locked && !*error && !strncmp(request, "icon ", 5) && icon_request(request + 5, &icon_size, &icon_app_id))
            put_icon(stream, icon_app_id, icon_size);
        else fputs("null", stream);
        fputs(",\"move_supported\":true,\"positions_supported\":true,\"send_window_supported\":true,\"send_output_supported\":true,\"mirror_supported\":true,\"mirrors\":[", stream);
        /* What "mirror-output" asked for; "active" is false while the source is missing or off. */
        const char *mirror_output, *mirror_source; bool mirror_active;
        for (size_t i = 0; output_mirror_list(i, &mirror_output, &mirror_source, &mirror_active); i++) {
            fputs(i ? ",{\"output\":" : "{\"output\":", stream); put_string(stream, mirror_output, 127);
            fputs(",\"source\":", stream); put_string(stream, mirror_source, 127);
            fprintf(stream, ",\"active\":%s}", mirror_active ? "true" : "false");
        }
        fputs("]}", stream); fclose(stream);
        if (length < 60000 || strcmp(request, "windows")) break;
    }
    if (length < 60000) sendto(fd, text, length, MSG_DONTWAIT | MSG_NOSIGNAL, (struct sockaddr *)&peer, msg.msg_namelen);
    free(text); return 0;
}
void tiling_init(void) {
    wl_list_init(&records); wl_list_init(&layouts); initialized = true;
    const char *runtime = getenv("XDG_RUNTIME_DIR"), *display = getenv("WAYLAND_DISPLAY");
    struct stat st;
    if (!runtime || !display || strchr(display, '/') || stat(runtime, &st) || st.st_uid != getuid()
        || (st.st_mode & 0077)) return;
    struct sockaddr_un addr = {.sun_family=AF_UNIX};
    if (snprintf(addr.sun_path, sizeof(addr.sun_path), "%s/tessel-tiling-%s.sock", runtime, display) >= (int)sizeof(addr.sun_path)) return;
    control_fd = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    if (control_fd < 0) return;
    int one = 1; setsockopt(control_fd, SOL_SOCKET, SO_PASSCRED, &one, sizeof(one));
    /* Recover only a dead, same-user socket left by a compositor crash. */
    if (!lstat(addr.sun_path, &st) && S_ISSOCK(st.st_mode) && st.st_uid == getuid()) {
        int probe = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
        if (probe >= 0) {
            if (connect(probe, (struct sockaddr *)&addr, sizeof(addr)) && errno == ECONNREFUSED)
                unlink(addr.sun_path);
            close(probe);
        }
    }
    if (bind(control_fd, (struct sockaddr *)&addr, sizeof(addr))) { close(control_fd); control_fd = -1; return; }
    chmod(addr.sun_path, 0600); strcpy(socket_path, addr.sun_path);
    control_source = wl_event_loop_add_fd(server.wl_event_loop, control_fd, WL_EVENT_READABLE, control, NULL);
}
void tiling_finish(void) {
    if (!initialized) return;
    set_enabled(false); initialized = false;
    if (idle) { wl_event_source_remove(idle); idle = NULL; }
    if (control_source) { wl_event_source_remove(control_source); control_source = NULL; }
    if (control_fd >= 0) { close(control_fd); control_fd = -1; unlink(socket_path); }
}
