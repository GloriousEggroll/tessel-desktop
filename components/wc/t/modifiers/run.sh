#!/bin/sh
# The control socket request "modifiers" in a private headless tessel-wc: own
# XDG_RUNTIME_DIR, HOME and config, no D-Bus. wtype holds modifiers on a
# virtual keyboard; without wtype the test is skipped (77). See check.py.
#   run.sh <tessel-wc>
set -u
WC=$1
HERE=$(cd "$(dirname "$0")" && pwd)
WTYPE=$(command -v wtype || true)
[ -n "$WTYPE" ] || { echo "wtype is not installed: skipped"; exit 77; }

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-mod.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
printf '<?xml version="1.0"?>\n<labwc_config><keyboard><default/></keyboard></labwc_config>\n' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOF
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
python3 -I "$HERE/check.py" "$WTYPE" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOF
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 60 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 40 "$D/wc.log"
	exit 1
fi
exit 0
