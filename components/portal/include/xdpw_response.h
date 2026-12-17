#ifndef XDPW_RESPONSE_H
#define XDPW_RESPONSE_H

/* org.freedesktop.impl.portal.Request responses (the same values as xdpw.h's PORTAL_RESPONSE_*),
 * here without the D-Bus and Wayland headers so the tests can use them. */
enum {
	XDPW_RESPONSE_SUCCESS = 0,
	XDPW_RESPONSE_CANCELLED = 1,
	XDPW_RESPONSE_OTHER = 2,
};

#endif
