#!/bin/sh
# Issue #128: layer surfaces are configured again only when their size
# changes, so a client that unmaps while other surfaces come and go is not
# disconnected for acking a configure that its unmap dropped. See client.c.
#   run.sh <tessel-wc> <layer-configure-client>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config,
# no D-Bus).
set -u
WC=$1 CLIENT=$2

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-lc.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
printf '<?xml version="1.0"?>\n<labwc_config><keyboard><default/></keyboard></labwc_config>\n' > "$D/cfg/rc.xml"
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOX
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
timeout 60 "$CLIENT" > "$D/check.log" 2>&1
echo "check rc=\$?" >> "$D/check.log"
"$WC" --exit
EOX
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; checks:"
cat "$D/check.log" 2>/dev/null
if [ $rc -ne 0 ] || ! grep -q '^check rc=0$' "$D/check.log" 2>/dev/null; then
	echo "--- compositor log (layer shell, tail):"
	grep -iE 'layer|configure|error' "$D/wc.log" | tail -n 40
	exit 1
fi
exit 0
