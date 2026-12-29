#!/bin/sh
# Issues #115 (also its Super+Shift+Left/Right under a tiling block), #117 and #114 (find the pointer) in a private headless
# tessel-wc with three outputs: own XDG_RUNTIME_DIR, HOME and config, no
# D-Bus. See check.py.
#   run.sh <tessel-wc> <input-extras-client>
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2")
HERE=$(cd "$(dirname "$0")" && pwd)

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-ie.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/dump"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<XML
<?xml version="1.0"?>
<labwc_config>
  <keyboard>
    <keybind key="F9"><action name="MoveToOutput" direction="next"/></keybind>
    <keybind key="F10"><action name="MoveToOutput" direction="previous"/></keybind>
    <keybind key="F8"><action name="Execute" command="touch $D/f8"/></keybind>
    <!-- Tessel keybindings begin: as tessel-configure-session writes them (#115). -->
    <keybind key="W-S-Left"><action name="MoveToOutput" direction="previous"/></keybind>
    <keybind key="W-S-Right"><action name="MoveToOutput" direction="next"/></keybind>
    <!-- Tessel keybindings end -->
  </keyboard>
  <mouse>
    <default/>
    <context name="All">
      <mousebind button="Side" action="Press"><action name="SendKeys" keys="C-c"/></mousebind>
      <mousebind button="Extra" action="Press"><action name="SendKeys" keys="F8"/></mousebind>
      <mousebind button="0x118" action="Press"><action name="Execute" command="touch $D/button9"/></mousebind>
    </context>
    <buttonMap button="Task" to="Middle"/>
  </mouse>
  <findPointer ctrl="yes" shake="yes"/>
</labwc_config>
XML
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 150 python3 -I "$HERE/check.py" "$CLIENT" "$WC" "$D" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${IE_KEEP:+IE_KEEP="$IE_KEEP"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=3 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_DUMP="$D/dump" \
	timeout 170 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- window log:"; tail -n 60 "$D/win.log" 2>/dev/null
	echo "--- compositor log (find-pointer, errors):"
	grep -E 'find-pointer|SendKeys|ERROR|rror' "$D/wc.log" | tail -n 40
	echo "--- compositor log (tail):"
	tail -n 40 "$D/wc.log"
	exit 1
fi
exit 0
