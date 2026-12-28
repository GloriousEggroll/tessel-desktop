#!/bin/sh
# Issue #131: interactive resizes of slow clients from the top and left edges,
# in a private headless tessel-wc: own XDG_RUNTIME_DIR, HOME and config, no
# D-Bus. What the output shows is read from the images WLR_HEADLESS_DUMP
# writes (direct scan-out is off: the picture is then always the whole
# output, not a window's own buffer). The X11 part needs Xwayland, the fractional scale wlr-randr; each is
# left out without them. See check.py.
#   run.sh <tessel-wc> <client> [<x11-client>]
# RP_DEBUG=1 runs the compositor with -d and prints its log's tail on failure.
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2") X11=${3:+$(realpath "$3")}
HERE=$(cd "$(dirname "$0")" && pwd)
[ -x "${WLR_XWAYLAND:-/usr/bin/Xwayland}" ] || X11=

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-rp.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/shown"
chmod 700 "$D/rt"
rule() { echo "<windowRule identifier=\"$1\" serverDecoration=\"no\"><action name=\"MoveTo\" x=\"$2\" y=\"$3\"/></windowRule>"; }
{
	echo '<?xml version="1.0"?><labwc_config><windowRules>'
	rule 'slow*' 300 200
	rule 'x11slow*' 300 200
	echo '</windowRules></labwc_config>'
} > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<SESSION
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
if [ -n "$X11" ]; then
	# Xwayland starts on demand: wait for its display
	for i in \$(seq 50); do [ -n "\${DISPLAY:-}" ] && break; sleep 0.1; done
fi
RP_SAVE=${RP_SAVE:-} timeout 280 python3 -I "$HERE/check.py" "$CLIENT" "$WC" "$D/shown" "$X11" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
SESSION
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	${ASAN_OPTIONS:+ASAN_OPTIONS="$ASAN_OPTIONS"} ${WLR_XWAYLAND:+WLR_XWAYLAND="$WLR_XWAYLAND"} \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_DUMP="$D/shown" WLR_SCENE_DISABLE_DIRECT_SCANOUT=1 \
	timeout 300 "$WC" ${RP_DEBUG:+-d} -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n "${RP_LINES:-60}" "$D/wc.log"
	exit 1
fi
exit 0
