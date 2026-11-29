#!/bin/sh
# Run tests/ui_headless.rs inside a private nested headless tessel-wc (tools/headless.md).
# Never touches the live session: own XDG_RUNTIME_DIR, own dbus-daemon (also used as
# the "system" bus, where the test serves a FAKE PolicyKit1 Authority), private XDG
# dirs, no input devices. No PAM helper / polkitd / real credentials are involved.
# MEASURE=1 also times the release binary the same way.
# CARGO (default: cargo) may point at a wrapper (e.g. a private overlay workspace).
set -eu
AGENT=${AGENT:-auth}
PACKAGE=tessel-auth
S=/run/user/1000/cbt/rust-$AGENT
R=$S/n
mkdir -p "$R/rt" "$R/cfg" "$R/xdg/config" "$R/xdg/cache" "$R/xdg/data"; chmod 700 "$R/rt"
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs or other session service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
CARGO=${CARGO:-cargo}
BIN=$(cd "$ROOT" && TMPDIR=$S $CARGO test -p $PACKAGE --test ui_headless --no-run --message-format=json 2>/dev/null \
      | jq -r 'select(.reason == "compiler-artifact" and .target.name == "ui_headless" and .executable != null) | .executable')
EXTRA=""
if [ "${MEASURE:-0}" = 1 ]; then
  (cd "$ROOT" && TMPDIR=$S $CARGO build --release -p $PACKAGE >/dev/null 2>&1)
  EXTRA="AUTH_RELEASE_BIN=$ROOT/target/release/tessel-auth"
fi
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
env DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS" AUTH_UI_ISOLATED_TEST=1 GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none \
GSK_RENDERER=cairo GSETTINGS_BACKEND=memory XDG_CONFIG_HOME="$R/xdg/config" XDG_CACHE_HOME="$R/xdg/cache" XDG_DATA_HOME="$R/xdg/data" \
TMPDIR="$S" $EXTRA timeout 300 "$BIN" > "$R/log" 2>&1; echo \$? > "$R/result"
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
