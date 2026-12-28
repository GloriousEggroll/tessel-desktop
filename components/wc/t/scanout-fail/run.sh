#!/bin/sh
# Issue #130: a direct scan-out commit that fails although its test succeeded
# (a secondary GPU's commit: its tests do not try the copy to the other GPU)
# must not freeze the output. Private headless tessel-wc with two outputs; a
# layer-shell background on HEADLESS-2 redraws grey 0x80 / 0x40 with every
# frame callback and is scanned out directly; WLR_HEADLESS_REFUSE_SCANOUT makes
# HEADLESS-2 refuse those commits. What the output shows is read from
# WLR_HEADLESS_DUMP: both greys must keep coming.
#   run.sh <tessel-wc> <mirror-client>
set -u
WC=$(realpath "$1") CLIENT=$(realpath "$2")
HERE=$(cd "$(dirname "$0")" && pwd)
D=$(mktemp -d "${TMPDIR:-/tmp}/wc-sf.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg" "$D/shown"
chmod 700 "$D/rt"
echo '<?xml version="1.0"?><labwc_config></labwc_config>' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"
cat > "$D/session.sh" <<EOT
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 60 python3 -I "$HERE/check.py" "$CLIENT" "$D/shown" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOT
chmod +x "$D/session.sh"
env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	SF_SECONDS="${SF_SECONDS:-3}" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	WLR_HEADLESS_DUMP="$D/shown" WLR_HEADLESS_REFUSE_SCANOUT="${REFUSE:-HEADLESS-2}" \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?
echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
echo "scan-out enabled: $(grep -c 'Direct scan-out enabled' "$D/wc.log"), failed commits: $(grep -c 'Failed to commit output HEADLESS-2' "$D/wc.log"), fallback: $(grep -c 'scan-out' "$D/wc.log")"
grep -i "scan-out" "$D/wc.log" | grep -v "enabled$\|disabled$" | cut -c14- | sort | uniq -c | head
if [ "$rc" != 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (tail):"
	tail -n 40 "$D/wc.log"
	exit 1
fi
exit 0
