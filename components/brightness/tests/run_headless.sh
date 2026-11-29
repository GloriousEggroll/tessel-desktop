#!/bin/sh
# Run tests/ui_headless.rs and tests/private_bus.rs (display mode: keyboard OSD,
# --settings) inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session: own XDG_RUNTIME_DIR, own D-Bus, private XDG
# dirs, no input devices; private_bus adds its own gio::TestDBus and fakes.
set -eu
AGENT=${AGENT:-brightness-manager}
S=/run/user/1000/cbt/rust-$AGENT
R=$S/n
mkdir -p "$R/rt" "$R/cfg" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state"; chmod 700 "$R/rt"
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs or other session service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
binary() {
  (cd "$ROOT" && TMPDIR=$S cargo test -p tessel-brightness --test "$1" --no-run --message-format=json 2>/dev/null) \
    | python3 -c 'import json,sys
for line in sys.stdin:
    m=json.loads(line)
    if m.get("reason")=="compiler-artifact" and m["target"]["name"]==sys.argv[1] and m.get("executable"): print(m["executable"])' "$1"
}
UI=$(binary ui_headless)
BUS=$(binary private_bus)
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
export BRIGHTNESS_UI_ISOLATED_TEST=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
  XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" XDG_STATE_HOME="$R/xdg/state" TMPDIR="$S"
status=0
timeout 120 "$UI" > "$R/log" 2>&1 || status=\$?
BRIGHTNESS_ISOLATED_DISPLAY=1 timeout 120 "$BUS" >> "$R/log" 2>&1 || status=\$?
echo \$status > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  HOME="$HOME" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 \
  WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" \
  > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
