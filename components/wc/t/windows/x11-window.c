// SPDX-License-Identifier: GPL-2.0-only
/*
 * An X11 window for t/windows/run.sh: x11-window CLASS. It sets WM_CLASS and
 * _NET_WM_PID and prints "ready" once mapped. For each line on stdin it asks
 * for the focus with _NET_ACTIVE_WINDOW.
 */
#include <stdio.h>
#include <unistd.h>
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>

int
main(int argc, char *argv[])
{
	Display *dpy = argc == 2 ? XOpenDisplay(NULL) : NULL;
	if (!dpy) {
		return 1;
	}
	Window root = DefaultRootWindow(dpy);
	Window win = XCreateSimpleWindow(dpy, root, 0, 0, 200, 150, 0, 0, 0x202020);
	XClassHint hint = { .res_name = argv[1], .res_class = argv[1] };
	XSetClassHint(dpy, win, &hint);
	long pid = getpid();
	XChangeProperty(dpy, win, XInternAtom(dpy, "_NET_WM_PID", False),
		XA_CARDINAL, 32, PropModeReplace, (unsigned char *)&pid, 1);
	XSelectInput(dpy, win, StructureNotifyMask);
	XMapWindow(dpy, win);
	XEvent event;
	do {
		XNextEvent(dpy, &event);
	} while (event.type != MapNotify);
	puts("ready");
	fflush(stdout);
	int c;
	while ((c = getchar()) != EOF) {
		if (c != '\n') {
			continue;
		}
		XEvent request = { .xclient = {
			.type = ClientMessage, .window = win, .format = 32,
			.message_type = XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False),
			.data.l = { 1, CurrentTime, 0 },
		} };
		XSendEvent(dpy, root, False,
			SubstructureRedirectMask | SubstructureNotifyMask, &request);
		XSync(dpy, False);
		puts("ok");
		fflush(stdout);
	}
	XCloseDisplay(dpy);
	return 0;
}
