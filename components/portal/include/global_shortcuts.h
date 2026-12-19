#ifndef GLOBAL_SHORTCUTS_H
#define GLOBAL_SHORTCUTS_H

struct xdpw_session;

// Stops watching the keys of a session that ends
void xdpw_global_shortcuts_session_finish(struct xdpw_session *sess);

#endif
