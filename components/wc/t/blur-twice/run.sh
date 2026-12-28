#!/bin/sh
# GTK 4.24 + Tessel's blur client: two background effect objects for one
# surface (see client.c), in a private headless tessel-wc: own
# XDG_RUNTIME_DIR, HOME and config, no D-Bus.
#   run.sh <tessel-wc> <client>
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2")

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-blur2.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
printf '<?xml version="1.0"?>\n<labwc_config/>\n' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 20 "$CLIENT" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 40 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 60 "$D/wc.log"
	exit 1
fi
exit 0
