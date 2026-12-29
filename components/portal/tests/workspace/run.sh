#!/bin/sh
# The "Entire workspace" ScreenCast source end to end (issue #119): a private headless tessel-wc
# with three outputs (wlr-randr sets their modes, positions, scales and a rotation), a private
# D-Bus without activatable services, a private PipeWire daemon (no session manager: the test
# consumer links itself), and the portal built from this tree. See check.py.
#   run.sh <tessel-wc> <xdg-desktop-portal-tessel> <helper build dir>
# Needs wayland-scanner, cc, pkg-config (wayland-client, libpipewire-0.3), pipewire, wlr-randr,
# dbus-daemon, busctl and python3 with python3-gobject. Never touches a real session: everything lives in a new
# directory, and the session script refuses to run outside its own XDG_RUNTIME_DIR.
set -u
WC=$1 PORTAL=$2 B=$3
HERE=$(cd "$(dirname "$0")" && pwd)
XML=$HERE/../../../wc/protocols/wlr-layer-shell-unstable-v1.xml
for tool in wayland-scanner cc pkg-config pipewire wlr-randr dbus-run-session busctl python3; do
	command -v "$tool" > /dev/null || { echo "SKIP: $tool is missing"; exit 77; }
done
python3 -I -c 'import gi' 2> /dev/null || { echo "SKIP: python3-gobject is missing"; exit 77; }

mkdir -p "$B"
wayland-scanner client-header "$XML" "$B/wlr-layer-shell-unstable-v1-client-protocol.h" &&
wayland-scanner private-code "$XML" "$B/wlr-layer-shell-unstable-v1-protocol.c" &&
wayland-scanner private-code "$(pkg-config --variable=pkgdatadir wayland-protocols)/stable/xdg-shell/xdg-shell.xml" \
	"$B/xdg-shell-protocol.c" &&
cc -Wall -O2 -o "$B/color-layers" "$HERE/color-layers.c" "$B/wlr-layer-shell-unstable-v1-protocol.c" "$B/xdg-shell-protocol.c" \
	-I"$B" $(pkg-config --cflags --libs wayland-client) &&
cc -Wall -O2 -o "$B/pw-frames" "$HERE/pw-frames.c" $(pkg-config --cflags --libs libpipewire-0.3) || exit 1

R=$(mktemp -d "${TMPDIR:-/var/tmp}/p119.XXXXXX") || exit 1
mkdir -p "$R/rt" "$R/home" "$R/cfg"
chmod 700 "$R/rt"
echo '<?xml version="1.0"?><labwc_config><core><decoration>client</decoration></core></labwc_config>' > "$R/cfg/rc.xml"
: > "$R/cfg/autostart"
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e '/<standard_session_servicedirs/d' \
	-e '/<servicedir>/d' /usr/share/dbus-1/session.conf > "$R/d.conf"
cat > "$R/pipewire.conf" <<'EOF'
context.properties = {
    core.daemon = true
    core.name = pipewire-0
    support.dbus = false
}
context.spa-libs = { support.* = support/libspa-support }
context.modules = [
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-link-factory }
    { name = libpipewire-module-metadata }
    { name = libpipewire-module-access }
]
EOF
cat > "$R/chooser.sh" <<EOF
#!/bin/sh
cat > "$R/chooser-input"
if [ -f "$R/choose" ]; then cat "$R/choose"; else head -n 1 "$R/chooser-input"; fi
EOF
chmod +x "$R/chooser.sh"
printf '[screencast]\nchooser_type=dmenu\nchooser_cmd=%s\n' "$R/chooser.sh" > "$R/portal.conf"

cat > "$R/session.sh" <<EOF
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$R/rt":?*) ;; *) "$WC" --exit; exit 1;; esac
export PIPEWIRE_RUNTIME_DIR="$R/rt" PIPEWIRE_REMOTE=pipewire-0
pipewire -c "$R/pipewire.conf" > "$R/pipewire.log" 2>&1 &
PW=\$!
wlr-randr --output HEADLESS-1 --custom-mode 800x600 --pos 0,0 --scale 1 &&
wlr-randr --output HEADLESS-2 --custom-mode 1200x800 --pos 800,100 --scale 2 &&
wlr-randr --output HEADLESS-3 --custom-mode 640x480 --pos 1400,-200 --transform 90 --scale 1 ||
	echo "wlr-randr failed" >> "$R/client.log"
wlr-randr >> "$R/client.log" 2>&1
"$B/color-layers" > "$R/layers.log" 2>&1 &
LAYERS=\$!
i=0; while ! grep -q ready "$R/layers.log" && [ \$i -lt 100 ]; do sleep 0.05; i=\$((i+1)); done
i=0; while [ ! -S "$R/rt/pipewire-0" ] && [ \$i -lt 100 ]; do sleep 0.05; i=\$((i+1)); done
XDPW_PERSIST_MODE=permanent "$PORTAL" -l DEBUG -c "$R/portal.conf" > "$R/portal.log" 2>&1 &
PORTAL_PID=\$!
i=0; while ! busctl --address="\$DBUS_SESSION_BUS_ADDRESS" status org.freedesktop.impl.portal.desktop.tessel > /dev/null 2>&1 && [ \$i -lt 100 ]; do sleep 0.05; i=\$((i+1)); done
timeout 120 python3 -I "$HERE/check.py" "$R" "$B" >> "$R/client.log" 2>&1
echo "check rc=\$?" >> "$R/client.log"
kill \$PORTAL_PID \$LAYERS; wait \$PORTAL_PID; echo "portal rc=\$?" >> "$R/client.log"
kill \$PW; wait \$PW
"$WC" --exit
EOF
chmod +x "$R/session.sh"

env -i HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
	GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=3 WLR_RENDERER=${RENDERER:-pixman} WLR_LIBINPUT_NO_DEVICES=1 \
	timeout 180 dbus-run-session --config-file="$R/d.conf" -- "$WC" -C "$R/cfg" -s "$R/session.sh" \
	> "$R/wc.log" 2>&1
echo "compositor rc=$?"
cat "$R/client.log"
echo "--- portal log (errors) ---"
grep -n "ERROR\|WARN" "$R/portal.log" | grep -v "unknown option" | head -20
echo "--- compositor log (workspace capture, errors) ---"
grep -n "workspace capture\|ERROR\|ssert" "$R/wc.log" | head -20
grep -q "Activating service" "$R/wc.log" && echo "FAIL: a D-Bus service was activated on the private bus"
status=1
grep -q "^check rc=0" "$R/client.log" && grep -q "^portal rc=143\|^portal rc=0" "$R/client.log" && status=0
[ -n "${KEEP:-}" ] && echo "kept $R" || rm -rf "$R"
exit $status
