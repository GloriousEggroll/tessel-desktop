#!/bin/sh
# tests/layout_real_daemon.rs (issue #44, arrangements of more than one row) with the
# real tessel-displays --daemon in a PRIVATE nested headless tessel-wc with four
# outputs (tools/headless.md): own XDG_RUNTIME_DIR, HOME and D-Bus. Never touches the
# live session. DISPLAYS and BIN: a tessel-displays and a layout_real_daemon binary
# built elsewhere (e.g. in a build chroot); otherwise cargo builds them.
set -eu
AGENT=${AGENT:-displays-layout}
R=/run/user/1000/cbt/rust-$AGENT/l
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/home/.config/tessel/displays" "$R/tmp"; chmod 700 "$R/rt"
printf '<labwc_config/>\n' > "$R/cfg/rc.xml"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
DISPLAYS=${DISPLAYS:-$TARGET/debug/tessel-displays}
BIN=${BIN:-}
[ -n "$BIN" ] || (cd "$ROOT" && cargo build -q -p tessel-displays)
[ -n "$BIN" ] || BIN=$(cd "$ROOT" && cargo test -p tessel-displays --test layout_real_daemon --no-run --message-format=json 2>/dev/null \
      | jq -r 'select(.reason == "compiler-artifact" and .target.name == "layout_real_daemon" and .executable) | .executable')
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
# A file from before POSITION existed.
cat > "$R/home/.config/tessel/displays/cfg.yaml" <<'YAML'
ARRANGE: ROW
ALIGN: TOP
ORDER:
- HEADLESS-1
- HEADLESS-2
- HEADLESS-3
- HEADLESS-4
LOG_THRESHOLD: INFO
YAML
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" XDG_CACHE_HOME="$R/home/.cache" XDG_DATA_HOME="$R/home/.local/share" XDG_STATE_HOME="$R/home/.local/state"
TESSEL_DISPLAYS_LAYOUT_ISOLATED=1 DISPLAYS="$DISPLAYS" DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none \
GSK_RENDERER=cairo GSETTINGS_BACKEND=memory TMPDIR="$R/tmp" timeout 90 "$BIN" > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 HOME="$R/home" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
  WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=4 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  timeout 150 dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
grep -E '^ok |all checks|panicked|timed out|assert' "$R/log" || tail -20 "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
echo "result: $(cat "$R/result" 2>/dev/null || echo none) ($R)"
[ "$(cat "$R/result" 2>/dev/null)" = 0 ]
