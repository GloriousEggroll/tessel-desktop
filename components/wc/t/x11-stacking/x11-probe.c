// SPDX-License-Identifier: GPL-2.0-only
/*
 * What an X11 program sees of the windows, for t/x11-stacking/run.sh: the
 * lookups GPU Screen Recorder (gsr-ui) makes on Wayland to name a replay
 * after the game (WindowUtils.cpp: the window under the pointer, found in
 * the X stacking order, then the X input focus), and _NET_ACTIVE_WINDOW.
 *   x11-probe
 * Prints "ready", then for each "query" line on stdin:
 *   "pointer X Y"    where the X server has the pointer
 *   "under CLASS"    the topmost mapped top-level window at that point in the
 *                    X stacking order (none: no window there)
 *   "focus CLASS"    the window with the X input focus, or its top-level
 *   "active CLASS"   _NET_ACTIVE_WINDOW on the root window
 *   "stack C1 C2 …"  the mapped top-level windows, bottom to top
 *   "ok"
 */
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>

static Display *dpy;
static Window root;

static int
ignore_errors(Display *d, XErrorEvent *e)
{
	return 0;
}

static void
print_class(Window win)
{
	XClassHint class = { 0 };
	if (win != None && XGetClassHint(dpy, win, &class) && class.res_class) {
		printf("%s", class.res_class);
	} else if (win != None) {
		printf("0x%lx", win);
	} else {
		printf("none");
	}
	if (class.res_name) {
		XFree(class.res_name);
	}
	if (class.res_class) {
		XFree(class.res_class);
	}
}

static bool
has_property(Window win, const char *name)
{
	Atom type = None;
	int format;
	unsigned long count, left;
	unsigned char *data = NULL;
	XGetWindowProperty(dpy, win, XInternAtom(dpy, name, False), 0, 1, False,
		AnyPropertyType, &type, &format, &count, &left, &data);
	if (data) {
		XFree(data);
	}
	return type != None;
}

/* A window the window manager manages: it has WM_STATE */
static bool
is_client(Window win)
{
	return has_property(win, "WM_STATE") || has_property(win, "_NET_WM_STATE");
}

static bool
is_shown(Window win, XWindowAttributes *attr)
{
	memset(attr, 0, sizeof(*attr));
	return XGetWindowAttributes(dpy, win, attr) && !attr->override_redirect
		&& attr->class == InputOutput && attr->map_state == IsViewable;
}

/* The top-level (client) window that holds WIN */
static Window
top_level(Window win)
{
	while (win != None && win != root && win != PointerRoot) {
		XWindowAttributes attr;
		if (is_shown(win, &attr) && is_client(win)) {
			return win;
		}
		Window r, parent, *children = NULL;
		unsigned int count;
		if (!XQueryTree(dpy, win, &r, &parent, &children, &count)) {
			return None;
		}
		if (children) {
			XFree(children);
		}
		win = parent;
	}
	return None;
}

static void
query(void)
{
	Window r, child;
	int x = 0, y = 0, wx, wy;
	unsigned int mask;
	XQueryPointer(dpy, root, &r, &child, &x, &y, &wx, &wy, &mask);
	printf("pointer %d %d\n", x, y);

	Window parent, *children = NULL;
	unsigned int count = 0;
	Window under = None;
	printf("stack");
	if (XQueryTree(dpy, root, &r, &parent, &children, &count) && children) {
		for (unsigned int i = 0; i < count; i++) {
			XWindowAttributes attr;
			if (!is_shown(children[i], &attr)) {
				continue;
			}
			printf(" ");
			print_class(children[i]);
			if (x >= attr.x && x <= attr.x + attr.width
					&& y >= attr.y && y <= attr.y + attr.height) {
				under = children[i];
			}
		}
		XFree(children);
	}
	printf("\nunder ");
	print_class(under);

	Window focus = None;
	int revert;
	XGetInputFocus(dpy, &focus, &revert);
	printf("\nfocus ");
	print_class(top_level(focus));

	Atom type = None;
	int format;
	unsigned long n, left;
	unsigned char *data = NULL;
	Window active = None;
	if (XGetWindowProperty(dpy, root, XInternAtom(dpy, "_NET_ACTIVE_WINDOW", False),
			0, 1, False, XA_WINDOW, &type, &format, &n, &left, &data) == Success
			&& type == XA_WINDOW && n == 1 && data) {
		active = *(Window *)data;
	}
	if (data) {
		XFree(data);
	}
	printf("\nactive ");
	print_class(active != None && is_client(active) ? active : None);
	printf("\n");
}

int
main(void)
{
	setvbuf(stdout, NULL, _IOLBF, 0);
	dpy = XOpenDisplay(NULL);
	if (!dpy) {
		return 1;
	}
	XSetErrorHandler(ignore_errors);
	root = DefaultRootWindow(dpy);
	puts("ready");
	char line[256];
	while (fgets(line, sizeof(line), stdin)) {
		if (!strcmp(line, "query\n")) {
			XSync(dpy, False);
			query();
		}
		puts("ok");
	}
	XCloseDisplay(dpy);
	return 0;
}
