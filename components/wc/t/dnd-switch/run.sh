#!/bin/sh
# Issue #67: Alt+Tab while a button holds a drag and drop, in a private
# headless tessel-wc: own XDG_RUNTIME_DIR, HOME and config, no D-Bus.
# See check.py.
#   run.sh <tessel-wc> <client>
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2")
HERE=$(cd "$(dirname "$0")" && pwd)

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-dnd.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/logs"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config>
  <keyboard>
    <keybind key="A-Tab"><action name="Execute" command="touch $D/alttab"/></keybind>
    <keybind key="W-Tab"><action name="NextWindow"/></keybind>
  </keyboard>
</labwc_config>
XML
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 100 python3 -I "$HERE/check.py" "$CLIENT" "$D/logs" "$D/alttab" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 110 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	for f in "$D"/logs/*.log; do echo "--- $(basename "$f"):"; grep -v '^ok$' "$f" | tail -n 40; done
	echo "--- compositor log (tail):"
	tail -n 80 "$D/wc.log"
	exit 1
fi
exit 0
