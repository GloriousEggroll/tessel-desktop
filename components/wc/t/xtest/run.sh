#!/bin/sh
# Issue #51: XTEST input of an X11 client (Steam Input, xdotool) must move the
# compositor's cursor and reach native Wayland windows.
#   run.sh <tessel-wc> <wl-input-log> <xtest-send>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config,
# no D-Bus), a fullscreen Wayland window that logs its input, and an X11
# client that sends XTEST motion, clicks, a wheel step and a key.
# Exit 77 (skipped) when Xwayland is not installed.
set -u
WC=$1 LOG_CLIENT=$2 XTEST=$3
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-xtest.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
echo '<labwc_config/>' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOF
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
"$LOG_CLIENT" > "$D/input.log" 2>&1 &
client=\$!
i=0
until grep -q '^ready' "$D/input.log" 2>/dev/null; do
	i=\$((i + 1)); [ \$i -gt 100 ] && break; sleep 0.1
done
sleep 0.3
"$XTEST" > "$D/xtest.log" 2>&1
echo "xtest rc=\$?" >> "$D/xtest.log"
i=0
while kill -0 \$client 2>/dev/null; do
	i=\$((i + 1)); [ \$i -gt 100 ] && { kill \$client; break; }; sleep 0.1
done
"$WC" --exit
EOF
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} \
	timeout 60 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; X client:"; cat "$D/xtest.log" 2>/dev/null
echo "--- Wayland client input:"; cat "$D/input.log" 2>/dev/null
echo "--- compositor log (xwayland-eis, Xwayland):"
grep -i "eis\|xwayland\|xtest" "$D/wc.log" | grep -v "^\s*$" | tail -n 30

fail=0
expect() {
	if grep -Eq "$1" "$D/input.log" 2>/dev/null; then
		echo "ok: $2"
	else
		echo "FAIL: $2 (no line matching '$1')"
		fail=1
	fi
}
expect '^(enter|motion) 200 150$' "absolute XTEST motion moved the cursor to 200,150"
expect '^button 272 1$' "left button press reached the Wayland window"
expect '^button 272 0$' "left button release reached the Wayland window"
expect '^motion 240 180$' "relative XTEST motion moved the cursor by 40,30"
expect '^button 273 1$' "right button press reached the Wayland window"
expect '^axis 0 15$' "a wheel step down reached the Wayland window"
expect '^key 30 1$' "key a reached the Wayland window"
# Only Xwayland may reach the EIS server: its socket has no path left
if ls "$D/rt" | grep -q eis; then
	echo "FAIL: the EIS socket is reachable by path:"; ls -l "$D/rt"
	fail=1
else
	echo "ok: no EIS socket path in XDG_RUNTIME_DIR"
fi
exit $fail
