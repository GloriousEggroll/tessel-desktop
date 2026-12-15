#!/bin/sh
# A screen stays on when the last one is unplugged or a layout is refused
# (issue #89), in a private headless tessel-wc: own XDG_RUNTIME_DIR, HOME and
# config, no D-Bus. Outputs are added and removed with key bindings (wtype)
# and switched with wlr-randr; without one of them the test is skipped (77).
# See check.py.
#   run.sh <tessel-wc>
set -u
WC=$1
HERE=$(cd "$(dirname "$0")" && pwd)
for tool in wtype wlr-randr; do
	command -v "$tool" > /dev/null || { echo "$tool is not installed: skipped"; exit 77; }
done

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-lo.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
bind() { echo "<keybind key=\"$1\"><action name=\"$2\" output_name=\"$3\"/></keybind>"; }
{
	echo '<?xml version="1.0"?><labwc_config><keyboard>'
	bind F1 VirtualOutputAdd DP-7
	bind F2 VirtualOutputAdd eDP-1
	bind F3 VirtualOutputAdd DP-5
	bind F4 VirtualOutputRemove DP-5
	bind F5 VirtualOutputAdd REFUSED
	bind F6 VirtualOutputRemove DP-7
	bind F7 VirtualOutputRemove HEADLESS-1
	echo '</keyboard></labwc_config>'
} > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOT
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 60 python3 -I "$HERE/check.py" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOT
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_REFUSE=REFUSED \
	timeout 80 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 60 "$D/wc.log"
	exit 1
fi
exit 0
