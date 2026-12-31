// SPDX-License-Identifier: GPL-2.0-only
/*
 * An X11 window for t/x11-focus/run.sh that takes the focus as Wine's
 * winex11 does: WM_HINTS input False and WM_TAKE_FOCUS ("globally active",
 * ICCCM 4.1.7), answering WM_TAKE_FOCUS with XSetInputFocus on itself.
 *   wine-window CLASS
 * Prints "at X Y" (where it is) and "ready" once mapped, then one line
 * per event:
 *   "take-focus" (a WM_TAKE_FOCUS came), "answered" (it set the input
 *   focus on itself for the WM_TAKE_FOCUS messages so far), "focus-in", "focus-out",
 *   "key KEYCODE" (a key press reached it)
 * Commands on stdin, one per line, each answered by "ok":
 *   delay MS     answer later WM_TAKE_FOCUS messages after MS milliseconds
 *                (a busy game thread); 0 answers at once
 *   activate     ask for the focus with _NET_ACTIVE_WINDOW
 *   spam N       change a property N times: the window manager reads each
 *                change back, so its X connection sends N requests
 */
#define _POSIX_C_SOURCE 200809L
#include <poll.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>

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
	setvbuf(stdout, NULL, _IOLBF, 0);
	Display *dpy = argc == 2 ? XOpenDisplay(NULL) : NULL;
	if (!dpy) {
		return 1;
	}
	Window root = DefaultRootWindow(dpy);
	Window win = XCreateSimpleWindow(dpy, root, 0, 0, 640, 480, 0, 0, 0x205020);
	XClassHint class = { .res_name = argv[1], .res_class = argv[1] };
	XSetClassHint(dpy, win, &class);
	XStoreName(dpy, win, argv[1]);
	long pid = getpid();
	XChangeProperty(dpy, win, XInternAtom(dpy, "_NET_WM_PID", False),
		XA_CARDINAL, 32, PropModeReplace, (unsigned char *)&pid, 1);
	Atom type = XInternAtom(dpy, "_NET_WM_WINDOW_TYPE_NORMAL", False);
	XChangeProperty(dpy, win, XInternAtom(dpy, "_NET_WM_WINDOW_TYPE", False),
		XA_ATOM, 32, PropModeReplace, (unsigned char *)&type, 1);
	XWMHints hints = { .flags = InputHint | StateHint, .input = False,
		.initial_state = NormalState };
	XSetWMHints(dpy, win, &hints);
	Atom take_focus = XInternAtom(dpy, "WM_TAKE_FOCUS", False);
	Atom protocols[] = { take_focus, XInternAtom(dpy, "WM_DELETE_WINDOW", False) };
	XSetWMProtocols(dpy, win, protocols, 2);
	/* A property the window manager reads back with one request */
	Atom spam = XInternAtom(dpy, "WM_WINDOW_ROLE", False);
	XSelectInput(dpy, win, StructureNotifyMask | FocusChangeMask | KeyPressMask);
	XMapWindow(dpy, win);
	XEvent event;
	do {
		XNextEvent(dpy, &event);
	} while (event.type != MapNotify);
	XSync(dpy, False);
	int x = 0, y = 0;
	Window child;
	XTranslateCoordinates(dpy, win, root, 0, 0, &x, &y, &child);
	printf("at %d %d\n", x, y);
	puts("ready");

	bool debug = getenv("WINE_WINDOW_DEBUG");
	long delay = 0, answer_at = -1;
	Time answer_time = CurrentTime;
	char buf[256];
	size_t buffered = 0;
	struct pollfd fds[] = {
		{ .fd = ConnectionNumber(dpy), .events = POLLIN },
		{ .fd = STDIN_FILENO, .events = POLLIN },
	};
	while (true) {
		while (XPending(dpy)) {
			XNextEvent(dpy, &event);
			if (debug && (event.type == FocusIn || event.type == FocusOut)) {
				printf("debug %ld %s mode %d detail %d serial %lu\n", now_msec(),
					event.type == FocusIn ? "focus-in" : "focus-out",
					event.xfocus.mode, event.xfocus.detail, event.xfocus.serial);
			}
			switch (event.type) {
			case ClientMessage:
				if ((Atom)event.xclient.data.l[0] == take_focus) {
					if (debug) {
						printf("debug %ld take-focus\n", now_msec());
					}
					puts("take-focus");
					answer_time = event.xclient.data.l[1];
					answer_at = now_msec() + delay;
				}
				break;
			case FocusIn:
				if ((event.xfocus.mode == NotifyNormal
						|| event.xfocus.mode == NotifyWhileGrabbed)
						&& event.xfocus.detail != NotifyPointer) {
					puts("focus-in");
				}
				break;
			case FocusOut:
				if ((event.xfocus.mode == NotifyNormal
						|| event.xfocus.mode == NotifyWhileGrabbed)
						&& event.xfocus.detail != NotifyPointer) {
					puts("focus-out");
				}
				break;
			case KeyPress:
				printf("key %u\n", event.xkey.keycode);
				break;
			}
		}
		if (answer_at >= 0 && now_msec() >= answer_at) {
			answer_at = -1;
			XSetInputFocus(dpy, win, RevertToParent, answer_time);
			XFlush(dpy);
			if (debug) {
				printf("debug %ld answered\n", now_msec());
			}
			puts("answered");
		}
		/*
		 * XFlush() also reads what came meanwhile into Xlib's queue, often
		 * the FocusIn for the answer just sent. The socket is empty then:
		 * poll() would sleep until some later event, and the checks saw no
		 * focus-in (the COPR i386 builder, and one CPU under taskset).
		 */
		if (XQLength(dpy)) {
			if (debug) {
				printf("debug %ld %d events already queued\n", now_msec(), XQLength(dpy));
			}
			continue;
		}
		int timeout = answer_at < 0 ? -1 : (int)(answer_at - now_msec());
		if (poll(fds, 2, timeout < 0 && answer_at >= 0 ? 0 : timeout) < 0) {
			return 1;
		}
		if (!fds[1].revents) {
			continue;
		}
		ssize_t length = read(STDIN_FILENO, buf + buffered,
			sizeof(buf) - 1 - buffered);
		if (length <= 0) {
			break;
		}
		buffered += length;
		buf[buffered] = '\0';
		char *line = buf, *end;
		while ((end = strchr(line, '\n'))) {
			*end = '\0';
			long n;
			if (sscanf(line, "delay %ld", &n) == 1) {
				delay = n;
			} else if (!strcmp(line, "activate")) {
				XEvent request = { .xclient = {
					.type = ClientMessage, .window = win, .format = 32,
					.message_type = XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False),
					.data.l = { 1, CurrentTime, 0 },
				} };
				XSendEvent(dpy, root, False,
					SubstructureRedirectMask | SubstructureNotifyMask, &request);
			} else if (sscanf(line, "spam %ld", &n) == 1) {
				for (long i = 0; i < n; i++) {
					char role[32];
					int role_length = snprintf(role, sizeof(role), "role-%ld", i);
					XChangeProperty(dpy, win, spam, XA_STRING, 8,
						PropModeReplace, (unsigned char *)role, role_length);
					if (i % 500 == 499) {
						XSync(dpy, False);
					}
				}
			}
			XSync(dpy, False);
			puts("ok");
			line = end + 1;
		}
		buffered = strlen(line);
		memmove(buf, line, buffered + 1);
	}
	XCloseDisplay(dpy);
	return 0;
}
