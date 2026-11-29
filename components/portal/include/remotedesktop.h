#ifndef REMOTEDESKTOP_H
#define REMOTEDESKTOP_H

#include "remotedesktop_common.h"

struct xdpw_session;

void xdpw_remotedesktop_session_init(struct xdpw_session *sess);
void xdpw_remotedesktop_session_finish(struct xdpw_session *sess);

#endif
