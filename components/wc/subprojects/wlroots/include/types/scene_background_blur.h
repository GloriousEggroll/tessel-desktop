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
/* Copies the composition to the output buffer, within clip (NULL: all of it). */
void scene_background_blur_finish(struct scene_background_blur *blur,
	struct wlr_render_pass *output_pass, const pixman_region32_t *clip);
/* Tessel, for tests: draw every pyramid level whole instead of around the region. */
void scene_background_blur_set_whole_passes(bool whole);
/* Tessel: buffer pixels a blurred region samples around itself. */
int scene_background_blur_reach(float radius);
/* Tessel: whether the scratch composition holds a whole frame (false when new). */
bool scene_background_blur_contents_valid(struct scene_background_blur *blur);
void scene_background_blur_set_contents_valid(struct scene_background_blur *blur, bool valid);
/* Tessel: the region this frame redraws in the scratch composition. */
pixman_region32_t *scene_background_blur_frame_damage(struct scene_background_blur *blur);
/* Tessel: the output buffer's damage, copied from the scratch composition. */
pixman_region32_t *scene_background_blur_output_damage(struct scene_background_blur *blur);

#endif
