#!/bin/sh
# Run tests/desktop_headless.rs inside a PRIVATE nested headless tessel-wc with two
# outputs (tools/headless.md). Own XDG_RUNTIME_DIR, own D-Bus, GIO_USE_VFS=local
# (no gvfs, so no trash:// daemon can be activated), temp HOME/XDG dirs set by
# the test itself under TMPDIR. Never touches the live session.
# DESKTOP_SCENARIO=<part of a name> runs only the matching scenarios.
# TESSEL_FILES_BIN=<tessel-files>: the drag-and-drop scenario with a real Files
# window (files_dnd); without it that scenario skips itself.
set -eu
R=/run/user/1000/cbt/rust-${AGENT:-wsdesk}/n
mkdir -p "$R/rt" "$R/cfg" "$R/tmp" "$R/home"; chmod 700 "$R/rt"
# Files at a fixed place on the second output, for the real drags of files_dnd.
cat > "$R/cfg/rc.xml" <<'XML'
<?xml version="1.0"?>
<labwc_config>
  <windowRules>
    <windowRule identifier="org.tessel.Files">
      <action name="MoveTo" x="1300" y="20" />
      <action name="ResizeTo" width="1240" height="680" />
    </windowRule>
  </windowRules>
</labwc_config>
XML
# No standard service dirs: the private bus must never D-Bus-activate a real portal, gvfs or other session service.
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
# BIN: a test binary built elsewhere (the mock chroot); otherwise build it here.
BIN=${BIN:-}
[ -n "$BIN" ] || BIN=$(cd "$ROOT" && TMPDIR=/run/user/1000/cbt/rust-${AGENT:-ws-desk} cargo test -p tessel-shell --test desktop_headless --no-run --message-format=json 2>/dev/null \
      | python3 -c 'import json,sys
for line in sys.stdin:
    m=json.loads(line)
    if m.get("reason")=="compiler-artifact" and m["target"]["name"]=="desktop_headless" and m.get("executable"): print(m["executable"])')
[ -n "$BIN" ] || { echo "build failed"; exit 1; }
rm -f "$R/result"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
DESKTOP_UI_ISOLATED_TEST=1 DESKTOP_SCENARIO="${DESKTOP_SCENARIO:-}" TESSEL_FILES_BIN="${TESSEL_FILES_BIN:-}" GDK_BACKEND=wayland NO_AT_BRIDGE=1 GTK_A11Y=none GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
GIO_USE_VFS=local TMPDIR="$R/tmp" \
timeout 420 "$BIN" --nocapture --test-threads=1 > "$R/log" 2>&1; echo \$? > "$R/result"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 \
  HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 \
  WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" \
  > "$R/tessel-wc.log" 2>&1 || true
cat "$R/log"
grep "Activating service" "$R/tessel-wc.log" && { echo "UNEXPECTED D-Bus activation on the private bus"; exit 1; }
exit "$(cat "$R/result" 2>/dev/null || echo 1)"
