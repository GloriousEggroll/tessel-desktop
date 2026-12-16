#!/bin/sh
# Run tests/ui_headless.rs inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session or real display state: own XDG_RUNTIME_DIR, own
# D-Bus (also used as the "system" bus), private XDG config/cache/data/state dirs,
# logging fakes first on PATH for every display/colour tool, a fake hdr-pattern,
# and a fake calibration backend in the test (no rc.xml write, no SIGHUP).
set -eu
AGENT=${AGENT:-hdr-calibration}
R=/run/user/1000/cbt/rust-$AGENT/n
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/bin" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state"; chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs or other session service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
for tool in tessel-displays wlr-randr kscreen-doctor xrandr hdr-pattern; do
  printf '#!/bin/sh\necho "%s $*" >> %s/calls.log\nexit 1\n' "$tool" "$R" > "$R/bin/$tool"; chmod +x "$R/bin/$tool"
done
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
# BIN= and APP= take binaries built elsewhere (the mock chroot): then nothing is built here.
APP=${APP:-$ROOT/target/debug/tessel-hdr-calibration}
if [ -z "${BIN:-}" ]; then
  (cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo build -q -p tessel-hdr-calibration --bin tessel-hdr-calibration)
  BIN=$(cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo test -p tessel-hdr-calibration --test ui_headless --no-run --message-format=json 2>/dev/null \
        | jq -r 'select(.reason == "compiler-artifact" and .target.name == "ui_headless" and .executable) | .executable')
fi
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
ls -la "\$XDG_RUNTIME_DIR" > "$R/runtime.txt"
DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" HDR_CALIBRATION_UI_ISOLATED_TEST=1 HDR_CALIBRATION_BIN="$APP" \
HDR_CALIBRATION_PATTERN="$R/bin/hdr-pattern" PATH="$R/bin:\$PATH" GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo \
GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0 TMPDIR="$R/tmp" XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" \
XDG_DATA_HOME="$R/xdg/data" XDG_STATE_HOME="$R/xdg/state" XDG_CONFIG_DIRS="$R/none" \
${HDR_TEST_SCREENSHOT:+HDR_TEST_SCREENSHOT=$HDR_TEST_SCREENSHOT} ${HDR_TEST_SHOTS:+HDR_TEST_SHOTS=$HDR_TEST_SHOTS} timeout 120 "$BIN" > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -u WAYLAND_DISPLAY -u DISPLAY -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  HOME="$HOME" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless \
  WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
echo "private XDG state written:"; find "$R/xdg" -type f | sed "s|$R/||"
echo "fake tool calls:"; cat "$R/calls.log" 2>/dev/null || echo "(none)"
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
