#!/bin/sh
# The control socket request send-window-output (and the MoveToOutput keyboard
# default) in a private headless tessel-wc with two outputs: own
# XDG_RUNTIME_DIR, HOME and config, no D-Bus. See check.py.
#   run.sh <tessel-wc> <wl-window>
set -u
WC=$1 WINDOW=$2
HERE=$(cd "$(dirname "$0")" && pwd)
WTYPE=$(command -v wtype || true)

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-so.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
# Built-in keyboard defaults, no server-side decorations (exact geometry),
# the normal test window at 100,80.
cat > "$D/cfg/rc.xml" <<'EOF'
<?xml version="1.0"?>
<labwc_config>
  <keyboard><default/></keyboard>
  <windowRules>
    <windowRule identifier="so-*" serverDecoration="no"/>
    <windowRule identifier="so-normal"><action name="MoveTo" x="100" y="80"/></windowRule>
  </windowRules>
</labwc_config>
EOF
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOF
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
python3 -I "$HERE/check.py" "$WINDOW" "$WC" "$WTYPE" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOF
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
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
