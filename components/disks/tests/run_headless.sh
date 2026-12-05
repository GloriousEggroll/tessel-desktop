#!/bin/sh
# Run tests/ui_headless.rs inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session or any real disk: own XDG_RUNTIME_DIR, own D-Bus (also used
# as the "system" bus, so no UDisks2 or polkit is reachable), private XDG/HOME dirs, no input
# devices, and a fake `pkexec` first in PATH that records each request and replays canned
# helper output. Devices come from a fake backend inside the test.
#   BIN=<prebuilt ui_headless test executable> APP_BIN=<prebuilt tessel-disks> tests/run_headless.sh
# (both default to a cargo build, which needs the GTK development packages).
set -eu
AGENT=${AGENT:-disks}
R=/run/user/1000/cbt/rust-$AGENT/n
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/home" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state" "$R/fake/bin"
chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs, UDisks2 or other service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" -e "/<servicedir>/d" \
  /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
if [ -z "${APP_BIN:-}" ]; then
  (cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo build -q -p tessel-disks --bin tessel-disks)
  APP_BIN="$ROOT/target/debug/tessel-disks"
fi
if [ -z "${BIN:-}" ]; then
  BIN=$(cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo test -p tessel-disks --test ui_headless --no-run --message-format=json 2>/dev/null \
        | jq -r 'select(.reason == "compiler-artifact" and .target.name == "ui_headless" and .executable) | .executable')
fi
# The fake pkexec: records argv and stdin, prints the reply the test chose, exits with its status.
cat > "$R/fake/bin/pkexec" <<'FAKE'
#!/bin/sh
D="$DISKS_FAKE_DIR"
n=$(ls "$D" | grep -c '^request-' || true)
printf '%s\n' "$@" > "$D/argv-$n"
cat > "$D/request-$n"
[ -f "$D/reply" ] && cat "$D/reply"
exit "$(cat "$D/status" 2>/dev/null || echo 0)"
FAKE
chmod +x "$R/fake/bin/pkexec"
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" TESSEL_DOCK_TEST_ISOLATED=1 DISKS_BIN="$APP_BIN" DISKS_FAKE_DIR="$R/fake" \
PATH="$R/fake/bin:\$PATH" HOME="$R/home" \
GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0 \
TMPDIR="$R/tmp" XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" \
XDG_STATE_HOME="$R/xdg/state" XDG_CONFIG_DIRS="$R/none" ${DISKS_TEST_SCREENSHOT:+DISKS_TEST_SCREENSHOT=$DISKS_TEST_SCREENSHOT} \
timeout 180 "$BIN" > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SYSTEM_BUS_ADDRESS -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  HOME="$R/home" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless \
  WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
