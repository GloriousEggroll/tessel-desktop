// SPDX-License-Identifier: GPL-2.0-only
/*
 * Sends synthetic input through XTEST, as Steam Input and xdotool do:
 * an absolute move to (200, 150), a left click, a relative move by
 * (40, 30), a right click, one wheel step down, then the key "a" (the
 * end marker wl-input-log waits for).
 *
 *   xtest-send keys STEP...
 * sends keys instead, through up to four X connections (Xwayland gives
 * each X client a connection to the compositor's EIS server of its own):
 *   @N     go on with connection N (1-4, opened when first used; 1 first)
 *   +SYM   press the key of keysym SYM (e.g. +Alt_L), -SYM release it
 *   sync   flush all connections, wait 300 ms
 *   close  close the current connection (keys it holds stay pressed)
 */
#define _DEFAULT_SOURCE
#include <stdio.h>
#include <string.h>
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

static int
send_keys(int argc, char *argv[])
{
	Display *dpys[5] = { NULL };
	int cur = 1;
	for (int i = 0; i < argc; i++) {
		const char *arg = argv[i];
		if (arg[0] == '@' && arg[1] >= '1' && arg[1] <= '4' && !arg[2]) {
			cur = arg[1] - '0';
			continue;
		}
		if (!strcmp(arg, "sync")) {
			for (int n = 1; n <= 4; n++) {
				if (dpys[n]) {
					XSync(dpys[n], False);
				}
			}
			usleep(300 * 1000);
			continue;
		}
		if (!dpys[cur]) {
			dpys[cur] = XOpenDisplay(NULL);
			if (!dpys[cur]) {
				fprintf(stderr, "cannot open the X display\n");
				return 1;
			}
		}
		Display *dpy = dpys[cur];
		if (!strcmp(arg, "close")) {
			XSync(dpy, False);
			XCloseDisplay(dpy);
			dpys[cur] = NULL;
			usleep(300 * 1000);
			continue;
		}
		if ((arg[0] != '+' && arg[0] != '-') || !arg[1]) {
			fprintf(stderr, "bad step %s\n", arg);
			return 1;
		}
		KeySym sym = XStringToKeysym(arg + 1);
		KeyCode code = sym != NoSymbol ? XKeysymToKeycode(dpy, sym) : 0;
		if (!code) {
			fprintf(stderr, "no key for %s\n", arg + 1);
			return 1;
		}
		XTestFakeKeyEvent(dpy, code, arg[0] == '+', CurrentTime);
		XFlush(dpy);
	}
	for (int n = 1; n <= 4; n++) {
		if (dpys[n]) {
			XSync(dpys[n], False);
			XCloseDisplay(dpys[n]);
		}
	}
	return 0;
}

int
main(int argc, char *argv[])
{
	if (argc > 1 && !strcmp(argv[1], "keys")) {
		return send_keys(argc - 2, argv + 2);
	}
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
