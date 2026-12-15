#!/bin/sh
# An output that shows another one's picture (issue #85), in a private headless
# tessel-wc: own XDG_RUNTIME_DIR, HOME and config, no D-Bus. What each output
# shows is read from the images WLR_HEADLESS_DUMP writes. Outputs are added and
# removed with key bindings (wtype), changed with wlr-randr and put to sleep
# with wlopm; without one of them the test is skipped (77). See check.py.
#   run.sh <tessel-wc> <mirror-client>
# MIRROR_RENDERER=gles2 or vulkan: with that renderer on a real GPU's render node.
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2")
HERE=$(cd "$(dirname "$0")" && pwd)
for tool in wtype wlr-randr wlopm; do
	command -v "$tool" > /dev/null || { echo "$tool is not installed: skipped"; exit 77; }
done

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-mi.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/shown"
chmod 700 "$D/rt"
bind() { echo "<keybind key=\"$1\"><action name=\"$2\" output_name=\"$3\"/></keybind>"; }
{
	echo '<?xml version="1.0"?><labwc_config><keyboard>'
	bind F1 VirtualOutputAdd DP-9
	bind F2 VirtualOutputRemove DP-9
	bind F3 VirtualOutputRemove HEADLESS-1
	bind F4 VirtualOutputAdd REFUSED
	bind F5 VirtualOutputRemove HEADLESS-2
	echo '</keyboard></labwc_config>'
} > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOT
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 150 python3 -I "$HERE/check.py" "$CLIENT" "$WC" "$D/shown" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOT
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_RENDERER="${MIRROR_RENDERER:-pixman}" WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_DUMP="$D/shown" WLR_HEADLESS_REFUSE=REFUSED \
	timeout 170 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
grep -q "Direct scan-out enabled" "$D/wc.log" && echo "(direct scan-out was used)"
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 80 "$D/wc.log"
	exit 1
fi
exit 0
