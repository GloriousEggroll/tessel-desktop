#!/bin/sh
# The control socket request "icon <size> <app id>" in a private headless
# tessel-wc (own XDG_RUNTIME_DIR, HOME and config, no D-Bus): an X11 window
# sets _NET_WM_ICON as Wine does, the reply carries it as a PNG. See check.py.
# Exit 77 (skipped) when Xwayland is not installed.
#   run.sh <tessel-wc> <x11-icon-window>
set -u
WC=$1 WINDOW=$2
HERE=$(cd "$(dirname "$0")" && pwd)
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-icon.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
echo '<labwc_config/>' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
python3 -I "$HERE/check.py" "$WINDOW" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 40 "$D/wc.log"
	exit 1
fi
exit 0
