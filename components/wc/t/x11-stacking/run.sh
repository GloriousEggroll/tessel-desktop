#!/bin/sh
# What X11 programs read of the windows (the X stacking order, the X input
# focus, _NET_ACTIVE_WINDOW) follows the compositor: GPU Screen Recorder names
# replays after the game from it. In a private headless tessel-wc with
# Xwayland: own XDG_RUNTIME_DIR, HOME and config, no D-Bus. See check.py.
# Skipped (77) without Xwayland.
#   run.sh <tessel-wc> <dnd-switch-client> <wine-window> <x11-probe>
# Debugging: XF_DEBUG=<regex> runs the compositor with -d and prints its
# matching log lines on failure, XF_LINES=<n> more lines of the client logs,
# XF_KEEP=<dir> keeps all logs there (steps.log: what the checks did and saw
# when, CLOCK_MONOTONIC ms).
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2") WINE=$(realpath "$3") PROBE=$(realpath "$4")
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "${WLR_XWAYLAND:-/usr/bin/Xwayland}" ] || exit 77

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-xs.XXXXXX") || exit 1
trap '[ -n "${XF_KEEP:-}" ] && mkdir -p "$XF_KEEP" && cp -r "$D/wc.log" "$D/check.log" "$D/logs" "$XF_KEEP"/; rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/logs"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="game" serverDecoration="no"><action name="MoveTo" x="0" y="0"/></windowRule>
    <windowRule identifier="steam" serverDecoration="no"><action name="MoveTo" x="300" y="200"/></windowRule>
    <windowRule identifier="browser" serverDecoration="no"><action name="MoveTo" x="960" y="420"/></windowRule>
  </windowRules>
  <desktops number="2"/>
  <keyboard>
    <keybind key="F9"><action name="GoToDesktop" to="1"/></keybind>
    <keybind key="F10"><action name="GoToDesktop" to="2"/></keybind>
    <keybind key="F11"><action name="SendToDesktop" to="2" follow="no"/></keybind>
    <keybind key="F12"><action name="ToggleFullscreen"/></keybind>
  </keyboard>
</labwc_config>
XML
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
# Xwayland starts on demand: wait for its display
for i in \$(seq 50); do [ -n "\${DISPLAY:-}" ] && break; sleep 0.1; done
timeout 90 python3 -I "$HERE/check.py" "$CLIENT" "$WINE" "$PROBE" "$D/logs" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${WLR_XWAYLAND:+WLR_XWAYLAND="$WLR_XWAYLAND"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout -k 10 100 "$WC" ${XF_DEBUG:+-d} -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	for f in "$D"/logs/*.log; do echo "--- $(basename "$f"):"; grep -v '^ok$' "$f" | tail -n ${XF_LINES:-40}; done
	echo "--- compositor log (tail):"
	if [ -n "${XF_DEBUG:-}" ]; then grep -E "$XF_DEBUG" "$D/wc.log" | tail -n 400; else tail -n 80 "$D/wc.log"; fi
	# Again at the end: build logs (meson, COPR) keep only the last lines
	echo "--- failed checks:"
	grep -v '^ok' "$D/check.log" 2>/dev/null
	exit 1
fi
exit 0
