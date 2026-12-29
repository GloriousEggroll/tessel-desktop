#!/bin/sh
# Windows dragged into the areas of a custom snap layout (issue #114): a wide
# centre with two stacked areas on either side, as Settings > Desktop Behavior >
# Snap layouts writes it, with and without a window gap, in a private headless
# tessel-wc: own XDG_RUNTIME_DIR, HOME and config, no D-Bus. See check.py.
#   run.sh <tessel-wc> <windows-client> [ignored]
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2") X11=${3:+$(realpath "$3")}
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "${WLR_XWAYLAND:-/usr/bin/Xwayland}" ] || X11=

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-sz.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/shown"
chmod 700 "$D/rt"
echo '<labwc_config/>' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOF
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 100 python3 -I "$HERE/check.py" "$CLIENT" "$WC" "$D/cfg/rc.xml" "$D/shown" "$X11" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOF
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${WLR_XWAYLAND:+WLR_XWAYLAND="$WLR_XWAYLAND"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_DUMP="$D/shown" \
	timeout 110 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 80 "$D/wc.log"
	exit 1
fi
exit 0
