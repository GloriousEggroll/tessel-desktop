#!/bin/sh
# Run tests/ui_headless.rs inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session: own XDG_RUNTIME_DIR, own D-Bus (also used as the
# "system" bus), private XDG config/cache/data/state dirs, no input devices.
# Process actions in the test go to a recording fake; the launcher test only
# starts/quits the tessel-system-monitor binary built here (it samples read-only).
set -eu
AGENT=${AGENT:-system-monitor}
R=/run/user/1000/cbt/rust-$AGENT/n
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state"; chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs or other session service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
# BIN (ui_headless test executable) and APP (tessel-system-monitor) may be given prebuilt,
# e.g. built in a mock chroot; otherwise they are built here.
if [ -z "${BIN:-}" ]; then
  (cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo build -q -p tessel-system-monitor --bins)
  BIN=$(cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo test -p tessel-system-monitor --test ui_headless --no-run --message-format=json 2>/dev/null \
        | jq -r 'select(.reason == "compiler-artifact" and .target.name == "ui_headless" and .executable) | .executable')
fi
APP=${APP:-$ROOT/target/debug/tessel-system-monitor}
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" TESSEL_DOCK_TEST_ISOLATED=1 SYSTEM_MONITOR_BIN="$APP" \
GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0 \
TMPDIR="$R/tmp" XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" \
XDG_STATE_HOME="$R/xdg/state" XDG_CONFIG_DIRS="$R/none" ${MONITOR_TEST_SCREENSHOT:+MONITOR_TEST_SCREENSHOT=$MONITOR_TEST_SCREENSHOT} ${MONITOR_TEST_SHOTS:+MONITOR_TEST_SHOTS=$MONITOR_TEST_SHOTS} \
timeout 120 "$BIN" > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -u WAYLAND_DISPLAY -u DISPLAY -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  HOME="$HOME" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless \
  WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
