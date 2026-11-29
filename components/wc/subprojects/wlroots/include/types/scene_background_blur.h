#ifndef TYPES_SCENE_BACKGROUND_BLUR_H
#define TYPES_SCENE_BACKGROUND_BLUR_H

#include <wlr/types/wlr_scene.h>

struct scene_background_blur;
bool scene_background_blur_prepare(struct wlr_scene_output *output, int width, int height);
void scene_background_blur_destroy(struct wlr_scene_output *output);
struct wlr_render_pass *scene_background_blur_begin(struct scene_background_blur *blur);
/* Consumes pass, including on failure. Returns the resumed composition pass. */
struct wlr_render_pass *scene_background_blur_apply(struct scene_background_blur *blur,
	struct wlr_render_pass *pass, const pixman_region32_t *region, float radius);
void scene_background_blur_finish(struct scene_background_blur *blur,
	struct wlr_render_pass *output_pass);

#endif
