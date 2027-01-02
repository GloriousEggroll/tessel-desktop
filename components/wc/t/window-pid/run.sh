#!/bin/sh
# The "pid" and "xwayland" fields of the control socket's "windows" entries,
# for a Wayland and an X11 window (GPU Screen Recorder names replays after the
# active window's process). In a private headless tessel-wc with Xwayland: own
# XDG_RUNTIME_DIR, HOME and config, no D-Bus. See check.py. Skipped (77)
# without Xwayland.
#   run.sh <tessel-wc> <dnd-switch-client> <wine-window>
# Debugging: WP_KEEP=<dir> keeps all logs there.
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2") WINE=$(realpath "$3")
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "${WLR_XWAYLAND:-/usr/bin/Xwayland}" ] || exit 77

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-wp.XXXXXX") || exit 1
trap '[ -n "${WP_KEEP:-}" ] && mkdir -p "$WP_KEEP" && cp -r "$D/wc.log" "$D/check.log" "$D/logs" "$WP_KEEP"/; rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/logs"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="game" serverDecoration="no"><action name="MoveTo" x="0" y="0"/></windowRule>
    <windowRule identifier="browser" serverDecoration="no"><action name="MoveTo" x="700" y="100"/></windowRule>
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
timeout 60 python3 -I "$HERE/check.py" "$CLIENT" "$WINE" "$D/logs" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${WLR_XWAYLAND:+WLR_XWAYLAND="$WLR_XWAYLAND"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout -k 10 80 "$WC" -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	for f in "$D"/logs/*.log; do echo "--- $(basename "$f"):"; grep -v '^ok$' "$f" | tail -n 40; done
	echo "--- compositor log (tail):"
	tail -n 80 "$D/wc.log"
	echo "--- failed checks:"
	grep -v '^ok' "$D/check.log" 2>/dev/null
	exit 1
fi
exit 0
