/*
 * pw-frames: a PipeWire video consumer for tests/workspace/run.sh (issue #119).
 *   pw-frames NODE_ID OUTDIR SECONDS
 * Links itself to the node (the private PipeWire has no session manager), takes
 * shared-memory frames in any 8-bit RGB format, and prints one line per event:
 *   format WIDTHxHEIGHT NAME      a (re)negotiated format
 *   frames N WIDTHxHEIGHT         frames that arrived at that size, when it changes and at the end
 * The 4th frame of each size is written to OUTDIR/frame-WIDTHxHEIGHT.ppm, and after
 * SIGUSR1 the 2nd frame after it to OUTDIR/snap-N.ppm ("wrote PATH" for each).
 */
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/buffers.h>
#include <spa/param/video/format-utils.h>
#include <spa/pod/builder.h>

struct data {
	struct pw_main_loop *loop;
	struct pw_context *context;
	struct pw_core *core;
	struct pw_stream *stream;
	struct spa_hook stream_listener;
	struct pw_proxy *link;
	struct spa_hook core_listener;
	struct spa_source *link_timer;
	int link_tries;
	bool paused;
	int snap_countdown;
	int snaps;
	struct spa_video_info_raw format;
	bool have_format;
	uint32_t target;
	const char *outdir;
	int frames_at_size;
	int frames_total;
};

static void print_count(struct data *d) {
	if (d->have_format) {
		printf("frames %d %ux%u\n", d->frames_at_size, d->format.size.width, d->format.size.height);
		fflush(stdout);
	}
}

static void write_ppm(struct data *d, const uint8_t *src, uint32_t stride, const char *path) {
	uint32_t w = d->format.size.width, h = d->format.size.height;
	FILE *f = fopen(path, "wb");
	if (!f) {
		return;
	}
	fprintf(f, "P6\n%u %u\n255\n", w, h);
	// byte offsets of R, G, B in a pixel, by SPA format (memory order)
	int r = 2, g = 1, b = 0;
	switch (d->format.format) {
	case SPA_VIDEO_FORMAT_RGBx:
	case SPA_VIDEO_FORMAT_RGBA:
		r = 0; g = 1; b = 2;
		break;
	case SPA_VIDEO_FORMAT_xRGB:
	case SPA_VIDEO_FORMAT_ARGB:
		r = 1; g = 2; b = 3;
		break;
	case SPA_VIDEO_FORMAT_xBGR:
	case SPA_VIDEO_FORMAT_ABGR:
		r = 3; g = 2; b = 1;
		break;
	default: // BGRx, BGRA
		break;
	}
	uint8_t *row = malloc((size_t)w * 3);
	for (uint32_t y = 0; y < h; y++) {
		const uint8_t *p = src + (size_t)y * stride;
		for (uint32_t x = 0; x < w; x++) {
			row[x * 3] = p[x * 4 + r];
			row[x * 3 + 1] = p[x * 4 + g];
			row[x * 3 + 2] = p[x * 4 + b];
		}
		fwrite(row, 1, (size_t)w * 3, f);
	}
	free(row);
	fclose(f);
	printf("wrote %s\n", path);
	fflush(stdout);
}

static void on_process(void *userdata) {
	struct data *d = userdata;
	struct pw_buffer *b = pw_stream_dequeue_buffer(d->stream);
	if (!b) {
		return;
	}
	struct spa_buffer *buf = b->buffer;
	struct spa_data *sd = &buf->datas[0];
	if (sd->data && sd->chunk && !(sd->chunk->flags & SPA_CHUNK_FLAG_CORRUPTED)
			&& sd->chunk->size > 0 && d->have_format) {
		d->frames_at_size++;
		d->frames_total++;
		uint32_t stride = sd->chunk->stride ? (uint32_t)sd->chunk->stride : d->format.size.width * 4;
		bool fits = (uint64_t)stride * d->format.size.height <= sd->maxsize;
		char path[4096];
		if (d->frames_at_size == 4 && fits) {
			snprintf(path, sizeof(path), "%s/frame-%ux%u.ppm", d->outdir,
				d->format.size.width, d->format.size.height);
			write_ppm(d, (const uint8_t *)sd->data + sd->chunk->offset, stride, path);
		}
		if (d->snap_countdown > 0 && --d->snap_countdown == 0 && fits) {
			snprintf(path, sizeof(path), "%s/snap-%d.ppm", d->outdir, ++d->snaps);
			write_ppm(d, (const uint8_t *)sd->data + sd->chunk->offset, stride, path);
		}
	}
	pw_stream_queue_buffer(d->stream, b);
}

static void on_param_changed(void *userdata, uint32_t id, const struct spa_pod *param) {
	struct data *d = userdata;
	if (param == NULL || id != SPA_PARAM_Format) {
		return;
	}
	uint32_t media_type, media_subtype;
	if (spa_format_parse(param, &media_type, &media_subtype) < 0
			|| media_type != SPA_MEDIA_TYPE_video || media_subtype != SPA_MEDIA_SUBTYPE_raw) {
		return;
	}
	print_count(d);
	spa_format_video_raw_parse(param, &d->format);
	d->have_format = true;
	d->frames_at_size = 0;
	printf("format %ux%u %u\n", d->format.size.width, d->format.size.height, d->format.format);
	fflush(stdout);

	// the producer's buffer parameters (shared memory, as this stream offers no modifiers) apply
}

static void arm_link_timer(struct data *d);

static void link_to_target(struct data *d) {
	if (d->link) {
		return;
	}
	uint32_t self = pw_stream_get_node_id(d->stream);
	if (self == SPA_ID_INVALID) {
		return;
	}
	struct pw_properties *props = pw_properties_new(NULL, NULL);
	pw_properties_setf(props, PW_KEY_LINK_OUTPUT_NODE, "%u", d->target);
	pw_properties_setf(props, PW_KEY_LINK_INPUT_NODE, "%u", self);
	pw_properties_set(props, PW_KEY_OBJECT_LINGER, "false");
	d->link = pw_core_create_object(d->core, "link-factory", PW_TYPE_INTERFACE_Link,
		PW_VERSION_LINK, &props->dict, 0);
	pw_properties_free(props);
	printf("link %u -> %u\n", d->target, self);
	fflush(stdout);
}

static void on_state_changed(void *userdata, enum pw_stream_state old,
		enum pw_stream_state state, const char *error) {
	struct data *d = userdata;
	fprintf(stderr, "pw-frames: state %s%s%s\n", pw_stream_state_as_string(state),
		error ? ": " : "", error ? error : "");
	if (state == PW_STREAM_STATE_PAUSED && !d->paused) {
		d->paused = true;
		arm_link_timer(d);
	} else if (state == PW_STREAM_STATE_ERROR || state == PW_STREAM_STATE_UNCONNECTED) {
		pw_main_loop_quit(d->loop);
	}
}

static const struct pw_stream_events stream_events = {
	PW_VERSION_STREAM_EVENTS,
	.state_changed = on_state_changed,
	.param_changed = on_param_changed,
	.process = on_process,
};

static void arm_link_timer(struct data *d) {
	struct timespec value = { .tv_nsec = 200 * 1000 * 1000 };
	pw_loop_update_timer(pw_main_loop_get_loop(d->loop), d->link_timer, &value, NULL, false);
}

static void on_core_error(void *userdata, uint32_t id, int seq, int res, const char *message) {
	struct data *d = userdata;
	fprintf(stderr, "pw-frames: error on object %u: %s (%d)\n", id, message, res);
	// the ports of a new node appear a little after it: try the link again
	if (d->link && id == pw_proxy_get_id(d->link) && d->link_tries < 25) {
		pw_proxy_destroy(d->link);
		d->link = NULL;
		arm_link_timer(d);
	}
}

static const struct pw_core_events core_events = {
	PW_VERSION_CORE_EVENTS,
	.error = on_core_error,
};

static void on_link_timer(void *userdata, uint64_t expirations) {
	struct data *d = userdata;
	d->link_tries++;
	link_to_target(d);
}

static void on_timeout(void *userdata, uint64_t expirations) {
	struct data *d = userdata;
	pw_main_loop_quit(d->loop);
}

static void on_signal(void *userdata, int signal_number) {
	struct data *d = userdata;
	if (signal_number == SIGUSR1) {
		d->snap_countdown = 2;
		return;
	}
	pw_main_loop_quit(d->loop);
}

int main(int argc, char *argv[]) {
	if (argc != 4) {
		fprintf(stderr, "usage: pw-frames NODE_ID OUTDIR SECONDS\n");
		return 2;
	}
	struct data d = {0};
	d.target = strtoul(argv[1], NULL, 10);
	d.outdir = argv[2];
	int seconds = atoi(argv[3]);

	pw_init(&argc, &argv);
	d.loop = pw_main_loop_new(NULL);
	struct pw_loop *loop = pw_main_loop_get_loop(d.loop);
	pw_loop_add_signal(loop, SIGTERM, on_signal, &d);
	pw_loop_add_signal(loop, SIGINT, on_signal, &d);
	pw_loop_add_signal(loop, SIGUSR1, on_signal, &d);
	struct spa_source *timer = pw_loop_add_timer(loop, on_timeout, &d);
	struct timespec value = { .tv_sec = seconds };
	pw_loop_update_timer(loop, timer, &value, NULL, false);

	d.link_timer = pw_loop_add_timer(loop, on_link_timer, &d);
	d.context = pw_context_new(loop, NULL, 0);
	d.core = pw_context_connect(d.context, NULL, 0);
	if (!d.core) {
		fprintf(stderr, "pw-frames: cannot connect to PipeWire: %s\n", strerror(errno));
		return 1;
	}
	pw_core_add_listener(d.core, &d.core_listener, &core_events, &d);
	d.stream = pw_stream_new(d.core, "pw-frames", pw_properties_new(
		PW_KEY_MEDIA_TYPE, "Video", PW_KEY_MEDIA_CATEGORY, "Capture",
		PW_KEY_MEDIA_ROLE, "Screen", NULL));
	pw_stream_add_listener(d.stream, &d.stream_listener, &stream_events, &d);

	uint8_t buffer[1024];
	struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
	const struct spa_pod *params[1];
	params[0] = spa_pod_builder_add_object(&builder,
		SPA_TYPE_OBJECT_Format, SPA_PARAM_EnumFormat,
		SPA_FORMAT_mediaType, SPA_POD_Id(SPA_MEDIA_TYPE_video),
		SPA_FORMAT_mediaSubtype, SPA_POD_Id(SPA_MEDIA_SUBTYPE_raw),
		SPA_FORMAT_VIDEO_format, SPA_POD_CHOICE_ENUM_Id(9,
			SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRx, SPA_VIDEO_FORMAT_BGRA,
			SPA_VIDEO_FORMAT_RGBx, SPA_VIDEO_FORMAT_RGBA, SPA_VIDEO_FORMAT_xRGB,
			SPA_VIDEO_FORMAT_ARGB, SPA_VIDEO_FORMAT_xBGR, SPA_VIDEO_FORMAT_ABGR),
		SPA_FORMAT_VIDEO_size, SPA_POD_CHOICE_RANGE_Rectangle(
			&SPA_RECTANGLE(1920, 1080), &SPA_RECTANGLE(1, 1), &SPA_RECTANGLE(16384, 16384)),
		SPA_FORMAT_VIDEO_framerate, SPA_POD_CHOICE_RANGE_Fraction(
			&SPA_FRACTION(30, 1), &SPA_FRACTION(0, 1), &SPA_FRACTION(1000, 1)));
	if (pw_stream_connect(d.stream, PW_DIRECTION_INPUT, PW_ID_ANY,
			PW_STREAM_FLAG_MAP_BUFFERS, params, 1) < 0) {
		fprintf(stderr, "pw-frames: cannot connect the stream\n");
		return 1;
	}
	pw_main_loop_run(d.loop);
	print_count(&d);
	printf("total %d\n", d.frames_total);
	fflush(stdout);
	pw_stream_destroy(d.stream);
	if (d.link) {
		pw_proxy_destroy(d.link);
	}
	pw_core_disconnect(d.core);
	pw_context_destroy(d.context);
	pw_main_loop_destroy(d.loop);
	pw_deinit();
	return 0;
}
