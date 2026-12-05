#!/bin/sh
# Run tests/ui_headless.rs (port of test_files_*.py) inside a private nested
# headless tessel-wc (tools/headless.md). Never touches the live session: own
# XDG_RUNTIME_DIR and Wayland socket, own D-Bus session bus (no standard
# service dirs: nothing can be D-Bus-activated, no gvfs/portal), GIO_USE_VFS=local,
# private HOME and XDG config/cache/data/state, no input devices (wtype/wlrctl
# drive the private compositor's virtual keyboard/pointer only). Every file
# operation happens under $R. Extra arguments filter check names.
set -eu
AGENT=${AGENT:-file-manager}
R=/run/user/1000/cbt/rust-$AGENT/n
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/home" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state" "$R/bin"; chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
# Launch fakes: nothing may start a real terminal or app service from a test.
for tool in systemd-run xdg-terminal-exec xdg-open gio; do
  printf '#!/bin/sh\necho "%s $*" >> "%s/tmp/calls.log"\nexit 0\n' "$tool" "$R" > "$R/bin/$tool"
done
chmod +x "$R/bin/"*
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
# TESSEL_FILES_UI_BIN: a prebuilt ui_headless binary (e.g. built in a build chroot).
BIN=${TESSEL_FILES_UI_BIN:-}
[ -n "$BIN" ] || BIN=$(cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-$AGENT cargo test -p tessel-files --test ui_headless --no-run --message-format=json 2>/dev/null \
      | jq -r 'select(.reason == "compiler-artifact" and .target.name == "ui_headless" and .executable) | .executable')
[ -n "$BIN" ] || { echo "build failed"; exit 1; }
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
PATH="$R/bin:\$PATH" HOME="$R/home" TESSEL_FILES_UI_ISOLATED_TEST=1 TESSEL_FILES_UI_SHOT="${TESSEL_FILES_UI_SHOT:-}" GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo \
GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0 GDK_DEBUG=no-portals GIO_USE_VFS=local TMPDIR="$R/tmp" XDG_CONFIG_HOME="$R/xdg/config" \
XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" XDG_STATE_HOME="$R/xdg/state" XDG_CONFIG_DIRS="$R/none" \
XDG_DATA_DIRS="$R/xdg/data:/usr/share" DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" \
timeout 900 "$BIN" $* > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS -u TMPDIR -i HOME="$R/home" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" \
  TMPDIR="$R" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
