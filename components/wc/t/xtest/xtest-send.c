// SPDX-License-Identifier: GPL-2.0-only
/*
 * Sends synthetic input through XTEST, as Steam Input and xdotool do:
 * an absolute move to (200, 150), a left click, a relative move by
 * (40, 30), a right click, one wheel step down, then the key "a" (the
 * end marker wl-input-log waits for).
 */
#define _DEFAULT_SOURCE
#include <stdio.h>
#include <unistd.h>
#include <X11/Xlib.h>
#include <X11/keysym.h>
#include <X11/extensions/XTest.h>

static void
step(Display *dpy)
{
	XSync(dpy, False);
	usleep(100 * 1000);
}

int
main(void)
{
	Display *dpy = XOpenDisplay(NULL);
	if (!dpy) {
		fprintf(stderr, "cannot open the X display\n");
		return 1;
	}
	int event, error, major, minor;
	if (!XTestQueryExtension(dpy, &event, &error, &major, &minor)) {
		fprintf(stderr, "no XTEST\n");
		return 1;
	}
	XTestFakeMotionEvent(dpy, -1, 200, 150, CurrentTime);
	step(dpy);
	XTestFakeButtonEvent(dpy, 1, True, CurrentTime);
	XTestFakeButtonEvent(dpy, 1, False, CurrentTime);
	step(dpy);
	XTestFakeRelativeMotionEvent(dpy, 40, 30, CurrentTime);
	step(dpy);
	XTestFakeButtonEvent(dpy, 3, True, CurrentTime);
	XTestFakeButtonEvent(dpy, 3, False, CurrentTime);
	step(dpy);
	XTestFakeButtonEvent(dpy, 5, True, CurrentTime);
	XTestFakeButtonEvent(dpy, 5, False, CurrentTime);
	step(dpy);
	KeyCode a = XKeysymToKeycode(dpy, XK_a);
	XTestFakeKeyEvent(dpy, a, True, CurrentTime);
	XTestFakeKeyEvent(dpy, a, False, CurrentTime);
	step(dpy);
	XCloseDisplay(dpy);
	return 0;
}
