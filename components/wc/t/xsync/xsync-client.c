// SPDX-License-Identifier: GPL-2.0-only
/*
 * Issue #131: an X11 window that takes part in _NET_WM_SYNC_REQUEST (EWMH)
 * as GTK and Chromium do, for t/xsync/run.sh.
 *   xsync-client <class> sync|ext|plain [width height]
 * "sync" lists _NET_WM_SYNC_REQUEST and publishes one (basic) counter, "ext"
 * a basic and an extended one, "plain" takes no part. After each
 * ConfigureNotify with a new size it redraws once the redraw delay is over,
 * then sets the counter to the serial of the last sync request.
 * Prints "ready" once mapped and these lines on stdout:
 *   request <serial> <extended flag>   a _NET_WM_SYNC_REQUEST arrived
 *   configure <w> <h>                  a ConfigureNotify with a new size
 *   counter <basic|extended> <value>   it set its counter
 * Commands on stdin, each answered with "ok":
 *   delay <ms>      redraw delay (default 0)
 *   answer 0|1      0: never set the counter (a hung client)
 *   resize <w> <h>  ask the window manager for a size (ConfigureRequest)
 */
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/sync.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static long long now_ms(void) {
	struct timespec ts;
	clock_gettime(CLOCK_MONOTONIC, &ts);
	return ts.tv_sec * 1000LL + ts.tv_nsec / 1000000;
}

static int64_t xsv_to_int64(XSyncValue v) {
	return (int64_t)(((uint64_t)(uint32_t)XSyncValueHigh32(v) << 32) | XSyncValueLow32(v));
}

static XSyncValue int64_to_xsv(int64_t value) {
	XSyncValue v;
	XSyncIntsToValue(&v, (unsigned int)(uint32_t)value, (int)(int32_t)((uint64_t)value >> 32));
	return v;
}

int main(int argc, char **argv) {
	if (argc < 3) {
		fprintf(stderr, "usage: xsync-client <class> sync|ext|plain [w h]\n");
		return 2;
	}
	const char *class = argv[1];
	bool sync = strcmp(argv[2], "plain") != 0;
	bool ext = strcmp(argv[2], "ext") == 0;
	int width = argc > 4 ? atoi(argv[3]) : 400, height = argc > 4 ? atoi(argv[4]) : 300;
	setvbuf(stdout, NULL, _IOLBF, 0);

	Display *dpy = XOpenDisplay(NULL);
	if (!dpy) {
		fprintf(stderr, "no X display\n");
		return 1;
	}
	int ev_base, err_base, major, minor;
	if (sync && (!XSyncQueryExtension(dpy, &ev_base, &err_base) ||
			!XSyncInitialize(dpy, &major, &minor))) {
		fprintf(stderr, "no SYNC extension\n");
		return 1;
	}
	Atom wm_protocols = XInternAtom(dpy, "WM_PROTOCOLS", False);
	Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
	Atom sync_request = XInternAtom(dpy, "_NET_WM_SYNC_REQUEST", False);
	Atom sync_counter_atom = XInternAtom(dpy, "_NET_WM_SYNC_REQUEST_COUNTER", False);

	int screen = DefaultScreen(dpy);
	Window win = XCreateSimpleWindow(dpy, RootWindow(dpy, screen), 0, 0, width, height, 0,
		BlackPixel(dpy, screen), WhitePixel(dpy, screen));
	XSelectInput(dpy, win, StructureNotifyMask | ExposureMask);
	XClassHint hint = { .res_name = (char *)class, .res_class = (char *)class };
	XSetClassHint(dpy, win, &hint);
	XStoreName(dpy, win, class);

	XSyncCounter basic = None, extended = None;
	int64_t extended_value = 0;
	if (sync) {
		Atom protocols[] = { wm_delete, sync_request };
		XSetWMProtocols(dpy, win, protocols, 2);
		basic = XSyncCreateCounter(dpy, int64_to_xsv(0));
		long counters[2] = { (long)basic, 0 };
		if (ext) {
			extended = XSyncCreateCounter(dpy, int64_to_xsv(0));
			counters[1] = (long)extended;
		}
		XChangeProperty(dpy, win, sync_counter_atom, XA_CARDINAL, 32, PropModeReplace,
			(unsigned char *)counters, ext ? 2 : 1);
	} else {
		XSetWMProtocols(dpy, win, &wm_delete, 1);
	}
	XMapWindow(dpy, win);
	GC gc = XCreateGC(dpy, win, 0, NULL);

	bool mapped = false, answer = true;
	int delay = 0;
	int64_t pending = 0; // serial of the last request, 0 if none
	bool pending_extended = false;
	long long redraw_at = -1; // when to redraw, -1 if nothing to do
	char line[256];
	size_t line_len = 0;
	bool stdin_open = true;

	for (;;) {
		while (XPending(dpy)) {
			XEvent ev;
			XNextEvent(dpy, &ev);
			if (ev.type == MapNotify && !mapped) {
				mapped = true;
				printf("ready %lu\n", (unsigned long)win);
			} else if (ev.type == ConfigureNotify) {
				if (ev.xconfigure.width != width || ev.xconfigure.height != height) {
					width = ev.xconfigure.width;
					height = ev.xconfigure.height;
					printf("configure %d %d\n", width, height);
					redraw_at = now_ms() + delay;
				}
			} else if (ev.type == ClientMessage && ev.xclient.message_type == wm_protocols &&
					(Atom)ev.xclient.data.l[0] == sync_request) {
				pending = (int64_t)(((uint64_t)(uint32_t)ev.xclient.data.l[3] << 32) |
					(uint32_t)ev.xclient.data.l[2]);
				pending_extended = ev.xclient.data.l[4] != 0;
				printf("request %lld %d\n", (long long)pending, pending_extended);
			} else if (ev.type == Expose && redraw_at < 0) {
				XFillRectangle(dpy, win, gc, 0, 0, width, height);
			}
		}

		if (redraw_at >= 0 && now_ms() >= redraw_at) {
			redraw_at = -1;
			XSetForeground(dpy, gc, BlackPixel(dpy, screen));
			XFillRectangle(dpy, win, gc, 0, 0, width, height);
			if (sync && answer && pending != 0) {
				if (pending_extended && extended != None) {
					extended_value = pending;
					XSyncSetCounter(dpy, extended, int64_to_xsv(extended_value));
					printf("counter extended %lld\n", (long long)extended_value);
				} else {
					XSyncSetCounter(dpy, basic, int64_to_xsv(pending));
					printf("counter basic %lld\n", (long long)pending);
				}
				pending = 0;
			}
			XFlush(dpy);
		}

		struct pollfd fds[2] = {
			{ .fd = ConnectionNumber(dpy), .events = POLLIN },
			{ .fd = 0, .events = stdin_open ? POLLIN : 0 },
		};
		int timeout = -1;
		if (redraw_at >= 0) {
			long long left = redraw_at - now_ms();
			timeout = left < 0 ? 0 : (int)left;
		}
		XFlush(dpy);
		if (poll(fds, 2, timeout) < 0) {
			break;
		}
		if (fds[1].revents & (POLLIN | POLLHUP)) {
			char c;
			ssize_t n = read(0, &c, 1);
			if (n <= 0) {
				break; // the driver is done
			}
			if (c != '\n' && line_len < sizeof(line) - 1) {
				line[line_len++] = c;
				continue;
			}
			line[line_len] = '\0';
			line_len = 0;
			int a, b;
			if (sscanf(line, "delay %d", &a) == 1) {
				delay = a;
			} else if (sscanf(line, "answer %d", &a) == 1) {
				answer = a != 0;
			} else if (sscanf(line, "resize %d %d", &a, &b) == 2) {
				XResizeWindow(dpy, win, a, b);
			} else if (strcmp(line, "counter?") == 0 && sync) {
				XSyncValue v;
				XSyncQueryCounter(dpy, ext ? extended : basic, &v);
				printf("value %lld\n", (long long)xsv_to_int64(v));
			}
			printf("ok\n");
		}
	}
	XCloseDisplay(dpy);
	return 0;
}
