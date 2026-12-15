#ifndef BACKGROUND_H
#define BACKGROUND_H

struct xdpw_state;

// Emits RunningApplicationsChanged if an application got its first window or
// lost its last one since the previous call
void xdpw_background_update(struct xdpw_state *state);

#endif
