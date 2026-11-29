#!/bin/sh
# Run tests/ui_headless.rs inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session or CUPS: own XDG_RUNTIME_DIR, own D-Bus session
# bus (no service directories, so nothing can be bus-activated), private HOME and
# XDG dirs, no input devices; CUPS_SERVER points at a socket that does not exist
# and every backend in the test is a FakeBackend. Extra arguments filter tests.
# SCREENSHOTS=<dir> also saves screenshots (light and dark) with grim inside the
# nested compositor.
set -eu
AGENT=${AGENT:-tessel-printers}
S=/run/user/1000/cbt/rust-$AGENT
R=$S/n
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/home" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data" "$R/xdg/state"
chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
: > "$R/cfg/autostart"
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
BIN=$(cd "$ROOT" && TMPDIR=$S cargo test -p tessel-printers --test ui_headless --no-run --message-format=json 2>/dev/null \
      | python3 -I -c 'import json,sys
for line in sys.stdin:
    m=json.loads(line)
    if m.get("reason")=="compiler-artifact" and m["target"]["name"]=="ui_headless" and m.get("executable"): print(m["executable"])')
[ -n "$BIN" ] || { echo "build failed"; exit 1; }
# THEME=light|dark: a Tessel Dock palette and a matching GTK preference in the
# private XDG dirs (the suite theme colours windows from the palette).
theme() {
  mkdir -p "$R/xdg/cache/tessel/dock" "$R/xdg/config/gtk-4.0"
  if [ "$1" = dark ]; then dark=true; bg="30, 32, 38"; fg="236, 236, 240"; accent="120, 174, 237"
  else dark=false; bg="246, 246, 248"; fg="30, 30, 34"; accent="27, 106, 202"; fi
  printf '{"version": 1, "is_dark": %s, "monitors": [{"name": "HEADLESS-1", "geometry": [0, 0, 1280, 720], "background": [%s], "foreground": [%s], "accent": [%s]}]}\n' \
    "$dark" "$bg" "$fg" "$accent" > "$R/xdg/cache/tessel/dock/palette.json"
  printf '[Settings]\ngtk-application-prefer-dark-theme=%s\n' "$dark" > "$R/xdg/config/gtk-4.0/settings.ini"
}
run() {
  rm -f "$R/result"
  cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
export PRINTERS_UI_ISOLATED_TEST=1 TESSEL_PRINTERS_UI_ISOLATED_TEST=1 PRINTERS_TEST_ROOT="$R/tmp" HOME="$R/home"
export GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo GSETTINGS_BACKEND=memory GTK_USE_PORTAL=0
export GDK_DEBUG=no-portals GIO_USE_VFS=local CUPS_SERVER="$R/no-cups.sock" TMPDIR="$R/tmp"
export XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" XDG_STATE_HOME="$R/xdg/state"
export XDG_CONFIG_DIRS="$R/none" ${EXTRA_ENV:-}
timeout 600 "$BIN" $* > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
  chmod +x "$R/run.sh"
  env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
    HOME="$R/home" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 \
    WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 RUST_BACKTRACE=1 \
    dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
  cat "$R/log"
  if grep "Activating service" "$R/tessel-wc.log"; then echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; fi
  return "$(cat "$R/result" 2>/dev/null || echo 1)"
}
theme light
EXTRA_ENV=${SCREENSHOTS:+"PRINTERS_SCREENSHOTS=$SCREENSHOTS PRINTERS_SCREENSHOT_TAG=light"} run "$@"
if [ -n "${SCREENSHOTS:-}" ]; then
  mkdir -p "$SCREENSHOTS"
  theme dark
  EXTRA_ENV="PRINTERS_SCREENSHOTS=$SCREENSHOTS PRINTERS_SCREENSHOT_TAG=dark" \
    run printers_list add_printer password popup server_unavailable
fi
