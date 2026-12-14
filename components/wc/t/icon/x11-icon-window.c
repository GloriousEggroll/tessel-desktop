// SPDX-License-Identifier: GPL-2.0-only
/*
 * An X11 window with WM_CLASS <class> whose _NET_WM_ICON holds solid
 * squares, as Wine sets it for a Windows program:
 *
 *   x11-icon-window <class> <icons>
 *
 * <icons> is a comma-separated list of SIZE:AARRGGBB (e.g.
 * "128:ffff0000,16:ff0000ff"). Prints "ready" once mapped, then reads lines
 * from stdin: each one replaces the icons ("-" removes the property). Exits
 * at the end of stdin.
 */
#define _DEFAULT_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <X11/Xutil.h>

static void
set_icons(Display *dpy, Window win, const char *spec)
{
	Atom icon = XInternAtom(dpy, "_NET_WM_ICON", False);
	if (!strcmp(spec, "-")) {
		XDeleteProperty(dpy, win, icon);
		XSync(dpy, False);
		return;
	}
	/* _NET_WM_ICON is CARDINAL[] of width, height, then ARGB pixels; Xlib
	 * takes format-32 data as longs. */
	size_t count = 0, capacity = 0;
	long *data = NULL;
	char *copy = strdup(spec), *save = NULL;
	for (char *part = strtok_r(copy, ",", &save); part; part = strtok_r(NULL, ",", &save)) {
		unsigned long size = 0, argb = 0;
		if (sscanf(part, "%lu:%lx", &size, &argb) != 2 || !size || size > 512) {
			continue;
		}
		size_t need = count + 2 + size * size;
		if (need > capacity) {
			capacity = need * 2;
			data = realloc(data, capacity * sizeof(*data));
		}
		data[count++] = size;
		data[count++] = size;
		for (unsigned long i = 0; i < size * size; i++) {
			data[count++] = (long)argb;
		}
	}
	free(copy);
	XChangeProperty(dpy, win, icon, XA_CARDINAL, 32, PropModeReplace,
		(unsigned char *)data, count);
	XSync(dpy, False);
	free(data);
}

int
main(int argc, char *argv[])
{
	if (argc != 3) {
		fprintf(stderr, "usage: x11-icon-window <class> <icons>\n");
		return 2;
	}
	Display *dpy = XOpenDisplay(NULL);
	if (!dpy) {
		fprintf(stderr, "cannot open the X display\n");
		return 1;
	}
	Window win = XCreateSimpleWindow(dpy, DefaultRootWindow(dpy), 0, 0, 200, 150, 0, 0, 0xffffff);
	XClassHint hint = { .res_name = argv[1], .res_class = argv[1] };
	XSetClassHint(dpy, win, &hint);
	XStoreName(dpy, win, "Icon test");
	set_icons(dpy, win, argv[2]);
	XSelectInput(dpy, win, StructureNotifyMask);
	XMapWindow(dpy, win);
	for (;;) {
		XEvent event;
		XNextEvent(dpy, &event);
		if (event.type == MapNotify) {
			break;
		}
	}
	printf("ready\n");
	fflush(stdout);
	char line[256];
	while (fgets(line, sizeof(line), stdin)) {
		line[strcspn(line, "\r\n")] = 0;
		if (*line) {
			set_icons(dpy, win, line);
			printf("set %s\n", line);
			fflush(stdout);
		}
	}
	XCloseDisplay(dpy);
	return 0;
}
