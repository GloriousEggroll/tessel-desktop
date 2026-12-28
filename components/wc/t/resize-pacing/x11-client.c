// SPDX-License-Identifier: GPL-2.0-only
/*
 * An X11 window for t/resize-pacing/run.sh (issue #131) that repaints
 * DELAY_MS after its size changes, as a slow X11 program (Steam's CEF) does.
 *   x11-client NAME DELAY_MS [sync]
 * The window (400x300, WM_CLASS NAME) has the body colour as its background
 * and bars of their own colours along each edge (the colours of client.c).
 * A left button press within 12 px of the top or left edge starts an
 * interactive resize from that edge with _NET_WM_MOVERESIZE, as client-side
 * decorations do. Prints "mapped", "configure W H MSEC" and
 * "draw W H MSEC" lines.
 * With "sync" it takes part in _NET_WM_SYNC_REQUEST (EWMH) as GTK and
 * Chromium do: it sets its XSync counter to the serial of the newest request
 * once it has drawn, and prints "request SERIAL UNANSWERED" (UNANSWERED:
 * earlier requests whose counter value it has not set yet) and
 * "counter SERIAL".
 */
#define _POSIX_C_SOURCE 200809L
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/Xutil.h>
#include <X11/extensions/sync.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <time.h>

#define BODY 0x306090
#define BAR_TOP 0xd02020
#define BAR_BOTTOM 0x20d020
#define BAR_LEFT 0xd0d020
#define BAR_RIGHT 0xd020d0
#define BAR 6
#define EDGE_GRIP 12

static long
now_msec(void)
{
	struct timespec now;
	clock_gettime(CLOCK_MONOTONIC, &now);
	return now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

int
main(int argc, char *argv[])
{
	if (argc < 3) {
		fprintf(stderr, "usage: x11-client NAME DELAY_MS [sync]\n");
		return 2;
	}
	setvbuf(stdout, NULL, _IOLBF, 0);
	int delay = atoi(argv[2]);
	Display *dpy = XOpenDisplay(NULL);
	if (!dpy) {
		return 1;
	}
	int screen = DefaultScreen(dpy);
	Window root = RootWindow(dpy, screen);
	int width = 400, height = 300, drawn_w = 0, drawn_h = 0;
	XSetWindowAttributes attrs = {
		.background_pixel = BODY,
		.event_mask = StructureNotifyMask | ExposureMask | ButtonPressMask,
	};
	Window win = XCreateWindow(dpy, root, 0, 0, width, height, 0,
		CopyFromParent, InputOutput, CopyFromParent,
		CWBackPixel | CWEventMask, &attrs);
	XClassHint class = { argv[1], argv[1] };
	XSetClassHint(dpy, win, &class);
	XStoreName(dpy, win, argv[1]);
	Atom moveresize = XInternAtom(dpy, "_NET_WM_MOVERESIZE", False);
	GC gc = XCreateGC(dpy, win, 0, NULL);

	bool sync = argc > 3 && !strcmp(argv[3], "sync");
	Atom wm_protocols = XInternAtom(dpy, "WM_PROTOCOLS", False);
	Atom sync_request = XInternAtom(dpy, "_NET_WM_SYNC_REQUEST", False);
	XSyncCounter counter = None;
	uint64_t newest_request = 0, answered = 0;
	int unanswered = 0;
	int sync_event, sync_error, major, minor;
	if (sync && XSyncQueryExtension(dpy, &sync_event, &sync_error)
			&& XSyncInitialize(dpy, &major, &minor)) {
		XSyncValue zero;
		XSyncIntToValue(&zero, 0);
		counter = XSyncCreateCounter(dpy, zero);
		long id = (long)counter;
		XChangeProperty(dpy, win, XInternAtom(dpy, "_NET_WM_SYNC_REQUEST_COUNTER", False),
			XA_CARDINAL, 32, PropModeReplace, (unsigned char *)&id, 1);
		Atom protocols[] = { sync_request };
		XSetWMProtocols(dpy, win, protocols, 1);
	}
	XMapWindow(dpy, win);
	XFlush(dpy);

	long repaint_at = 0;
	bool mapped = false;
	int fd = ConnectionNumber(dpy);
	for (;;) {
		if (!XPending(dpy)) {
			fd_set fds;
			FD_ZERO(&fds);
			FD_SET(fd, &fds);
			struct timeval tv, *timeout = NULL;
			if (repaint_at) {
				long left = repaint_at - now_msec();
				if (left < 0) {
					left = 0;
				}
				tv.tv_sec = left / 1000;
				tv.tv_usec = (left % 1000) * 1000;
				timeout = &tv;
			}
			select(fd + 1, &fds, NULL, NULL, timeout);
		}
		while (XPending(dpy)) {
			XEvent ev;
			XNextEvent(dpy, &ev);
			if (ev.type == MapNotify && !mapped) {
				mapped = true;
				printf("mapped\n");
				repaint_at = now_msec();
			} else if (ev.type == ConfigureNotify
					&& (ev.xconfigure.width != width
						|| ev.xconfigure.height != height)) {
				width = ev.xconfigure.width;
				height = ev.xconfigure.height;
				printf("configure %d %d %ld\n", width, height, now_msec());
				if (!repaint_at) {
					repaint_at = now_msec() + delay;
				}
			} else if (ev.type == Expose && ev.xexpose.count == 0
					&& !repaint_at) {
				repaint_at = now_msec() + (drawn_w == width
					&& drawn_h == height ? 0 : delay);
			} else if (ev.type == ClientMessage && counter != None
					&& ev.xclient.message_type == wm_protocols
					&& (Atom)ev.xclient.data.l[0] == sync_request) {
				newest_request = (uint64_t)(uint32_t)ev.xclient.data.l[2]
					| (uint64_t)(uint32_t)ev.xclient.data.l[3] << 32;
				printf("request %llu %d\n", (unsigned long long)newest_request,
					unanswered);
				unanswered++;
			} else if (ev.type == ButtonPress && ev.xbutton.button == Button1) {
				int direction = -1;
				if (ev.xbutton.y < EDGE_GRIP) {
					direction = 1; /* _NET_WM_MOVERESIZE_SIZE_TOP */
				} else if (ev.xbutton.x < EDGE_GRIP) {
					direction = 7; /* _NET_WM_MOVERESIZE_SIZE_LEFT */
				}
				if (direction < 0) {
					continue;
				}
				XUngrabPointer(dpy, CurrentTime);
				XEvent msg = { .xclient = {
					.type = ClientMessage,
					.window = win,
					.message_type = moveresize,
					.format = 32,
					.data.l = { ev.xbutton.x_root, ev.xbutton.y_root,
						direction, Button1, 1 },
				} };
				XSendEvent(dpy, root, False,
					SubstructureRedirectMask | SubstructureNotifyMask, &msg);
				XFlush(dpy);
				printf("resize %d\n", direction);
			}
		}
		if (repaint_at && now_msec() >= repaint_at) {
			repaint_at = 0;
			int w = width, h = height;
			XSetForeground(dpy, gc, BODY);
			XFillRectangle(dpy, win, gc, 0, 0, w, h);
			XSetForeground(dpy, gc, BAR_TOP);
			XFillRectangle(dpy, win, gc, 0, 0, w, BAR);
			XSetForeground(dpy, gc, BAR_BOTTOM);
			XFillRectangle(dpy, win, gc, 0, h - BAR, w, BAR);
			XSetForeground(dpy, gc, BAR_LEFT);
			XFillRectangle(dpy, win, gc, 0, BAR, BAR, h - 2 * BAR);
			XSetForeground(dpy, gc, BAR_RIGHT);
			XFillRectangle(dpy, win, gc, w - BAR, BAR, BAR, h - 2 * BAR);
			XSync(dpy, False);
			if (counter != None && newest_request != answered) {
				XSyncValue value;
				XSyncIntsToValue(&value, (unsigned int)newest_request,
					(int)(newest_request >> 32));
				XSyncSetCounter(dpy, counter, value);
				XFlush(dpy);
				answered = newest_request;
				unanswered = 0;
				printf("counter %llu\n", (unsigned long long)answered);
			}
			drawn_w = w;
			drawn_h = h;
			printf("draw %d %d %ld\n", w, h, now_msec());
		}
	}
}
