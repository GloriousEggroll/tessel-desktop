#!/bin/sh
# Issue #131: _NET_WM_SYNC_REQUEST of X11 windows (wlroots xwayland/xwm.c),
# in a private headless tessel-wc with Xwayland: own XDG_RUNTIME_DIR, HOME
# and config, no D-Bus. See check.py. Skipped (77) without Xwayland.
#   run.sh <tessel-wc> <dnd-switch-client> <xsync-client>
# XS_LINES=<n>: more lines of the logs on failure, XS_SHOW=1: the logs also on success.
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2") XSYNC=$(realpath "$3")
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "${WLR_XWAYLAND:-/usr/bin/Xwayland}" ] || exit 77

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-xs.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/logs"
chmod 700 "$D/rt"
# No <mouse> section: the default mousebinds (Super+Right drag resizes)
cat > "$D/cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="syncwin"><action name="MoveTo" x="100" y="100"/></windowRule>
    <windowRule identifier="extwin"><action name="MoveTo" x="700" y="100"/></windowRule>
    <windowRule identifier="plainwin"><action name="MoveTo" x="700" y="450"/></windowRule>
  </windowRules>
</labwc_config>
XML
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
# Xwayland starts on demand: wait for its display
for i in \$(seq 50); do [ -n "\${DISPLAY:-}" ] && break; sleep 0.1; done
timeout 150 python3 -I "$HERE/check.py" "$CLIENT" "$XSYNC" "$D/logs" "$D/wc.log" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${WLR_XWAYLAND:+WLR_XWAYLAND="$WLR_XWAYLAND"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 170 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
failed=0
[ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null && failed=1
if [ $failed = 1 ] || [ -n "${XS_SHOW:-}" ]; then
	for f in "$D"/logs/*.log; do echo "--- $(basename "$f"):"; grep -v '^ok$' "$f" | tail -n ${XS_LINES:-60}; done
	echo "--- compositor log (sync, errors):"
	grep -E 'sync|xwm|ERROR|assert' "$D/wc.log" | tail -n ${XS_LINES:-60}
	echo "--- compositor log (tail):"
	tail -n 30 "$D/wc.log"
fi
exit $failed
