#!/bin/sh
# Issue #85 with the real tessel-displays --daemon in a PRIVATE nested headless
# tessel-wc (tools/headless.md): own XDG_RUNTIME_DIR, HOME and D-Bus. MIRROR in
# cfg.yaml is applied at start and over the daemon's socket, follows hotplug and
# a source that is turned off, and ends again. Never touches the live session.
# Needs wtype, wlr-randr, jq, python3 and a tessel-wc that mirrors.
# DISPLAYS and WC: a tessel-displays and a tessel-wc built elsewhere; R: a short
# private directory; SHOT: a file for a picture of the Displays window (grim).
set -eu
AGENT=${AGENT:-displays-mirror}
R=${R:-/run/user/1000/cbt/rust-$AGENT/m}
WC=${WC:-tessel-wc}
SHOT=${SHOT:-}
for tool in "$WC" wtype wlr-randr jq python3 dbus-run-session; do
  command -v "$tool" > /dev/null || { echo "$tool is not installed"; exit 1; }
done
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
[ -n "${DISPLAYS:-}" ] || { (cd "$ROOT" && cargo build -q -p tessel-displays); DISPLAYS=${CARGO_TARGET_DIR:-$ROOT/target}/debug/tessel-displays; }
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/home/.config/tessel/displays"; chmod 700 "$R/rt"
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
# The daemon runs `tessel-wc --reconfigure`.
mkdir "$R/bin"; ln -s "$(command -v "$WC")" "$R/bin/tessel-wc"
bind() { echo "<keybind key=\"$1\"><action name=\"$2\" output_name=\"$3\"/></keybind>"; }
{
  echo '<labwc_config><keyboard>'
  bind F1 VirtualOutputAdd DP-5
  bind F2 VirtualOutputRemove DP-5
  bind F3 VirtualOutputRemove HEADLESS-1
  echo '</keyboard></labwc_config>'
} > "$R/cfg/rc.xml"
CFG=$R/home/.config/tessel/displays/cfg.yaml
printf 'MIRROR:\n  HEADLESS-2: HEADLESS-1\nORDER: [HEADLESS-1, HEADLESS-2, HEADLESS-3]\nCALLBACK_CMD: ""\nLOG_THRESHOLD: INFO\n' > "$CFG"
cp "$CFG" "$R/cfg.before"
cat > "$R/ask.py" <<'PY'
import json, os, socket, sys, tempfile
runtime = os.environ["XDG_RUNTIME_DIR"]
if sys.argv[1] == "wc":  # what the compositor mirrors
    with tempfile.TemporaryDirectory(dir=runtime) as d, socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
        s.bind(d + "/r"); s.settimeout(5)
        s.sendto(b"status", f"{runtime}/tessel-tiling-{os.environ['WAYLAND_DISPLAY']}.sock")
        print(" ".join(f"{m['output']}={m['source']}" for m in json.loads(s.recv(65536))["mirrors"] if m["active"]))
else:  # one request to the daemon: OP and a JSON CFG
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(8); s.connect(runtime + "/tessel-displays.sock")
        s.sendall(f"OP: {sys.argv[1]}\n".encode() + (b"CFG: " + sys.argv[2].encode() if len(sys.argv) > 2 else b""))
        reply = b""
        while chunk := s.recv(65536):
            reply += chunk
        sys.stdout.write(reply.decode())
PY
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$R/rt":wayland-*) ;; *) exit 1;; esac
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS"
ask() { python3 -I "$R/ask.py" "\$@"; }
# What is mirrored, then where every screen that is on is.
now() { echo "[\$(ask wc)] \$(wlr-randr --json | jq -r '[.[] | select(.enabled) | "\(.name)@\(.position.x)"] | sort | join(" ")')"; }
expect() {
  i=0
  while [ "\$(now)" != "\$1" ] && [ \$i -lt 40 ]; do sleep 0.1; i=\$((i + 1)); done
  sleep 0.5
  found=\$(now)
  if [ "\$found" = "\$1" ]; then echo "ok \$2"; else echo "FAIL \$2: '\$found', expected '\$1'"; failed=1; fi
}
failed=0
wtype -s 80000 & keyboard=\$!
"$DISPLAYS" --daemon & daemon=\$!
expect "[HEADLESS-2=HEADLESS-1] HEADLESS-1@0 HEADLESS-2@0 HEADLESS-3@1280" "the saved mirror is there at start, the third screen beside the source"
ask GET > "$R/get.yaml"
if grep -q "MIRROR_SUPPORTED: true" "$R/get.yaml" && grep -q "MIRROR: HEADLESS-1" "$R/get.yaml"; then echo "ok GET reports it"; else echo "FAIL GET"; failed=1; fi
if [ -n "$SHOT" ]; then
  wlr-randr --output HEADLESS-3 --custom-mode 1280x1100; sleep 0.5
  GDK_BACKEND=wayland GSK_RENDERER=cairo "$DISPLAYS" & window=\$!
  sleep 3; grim "$SHOT"; kill \$window; wait \$window
fi
ask CFG_SET '{"DISABLED": {"HEADLESS-1": null}}' > /dev/null
expect "[] HEADLESS-2@0 HEADLESS-3@1280" "its source is turned off: a screen of its own, in its place"
ask CFG_DEL '{"DISABLED": {"HEADLESS-1": null}}' > /dev/null
expect "[HEADLESS-2=HEADLESS-1] HEADLESS-1@0 HEADLESS-2@0 HEADLESS-3@1280" "and on: a mirror again"
ask CFG_DEL '{"MIRROR": {"HEADLESS-2": ""}}' > /dev/null
expect "[] HEADLESS-1@0 HEADLESS-2@1280 HEADLESS-3@2560" "mirroring ends (as Revert does it)"
ask CFG_SET '{"MIRROR": {"HEADLESS-3": "DP-5"}}' > /dev/null
expect "[] HEADLESS-1@0 HEADLESS-2@1280 HEADLESS-3@2560" "a source that is not connected changes nothing"
wtype -k F1
expect "[HEADLESS-3=DP-5] DP-5@2560 HEADLESS-1@0 HEADLESS-2@1280 HEADLESS-3@2560" "until it is plugged in"
wtype -k F2
expect "[] HEADLESS-1@0 HEADLESS-2@1280 HEADLESS-3@2560" "unplugged: a screen of its own"
wtype -k F1
expect "[HEADLESS-3=DP-5] DP-5@2560 HEADLESS-1@0 HEADLESS-2@1280 HEADLESS-3@2560" "back: a mirror"
ask CFG_SET '{"MIRROR": {"HEADLESS-3": "HEADLESS-1", "HEADLESS-2": "HEADLESS-1"}}' > /dev/null
expect "[HEADLESS-3=HEADLESS-1 HEADLESS-2=HEADLESS-1] DP-5@1280 HEADLESS-1@0 HEADLESS-2@0 HEADLESS-3@0" "two mirrors of one screen"
kill \$daemon; wait \$daemon
"$DISPLAYS" --daemon & daemon=\$!
expect "[HEADLESS-2=HEADLESS-1] DP-5@2560 HEADLESS-1@0 HEADLESS-2@0 HEADLESS-3@1280" "a new daemon goes back to what was saved"
wtype -k F3
expect "[] DP-5@2560 HEADLESS-2@0 HEADLESS-3@1280" "the source is unplugged"
kill \$daemon; wait \$daemon
kill \$keyboard
echo \$failed > "$R/result"
"$WC" --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 HOME="$R/home" PATH="$R/bin:$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
  WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=3 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  timeout 120 dbus-run-session --config-file="$R/d.conf" -- "$WC" -C "$R/cfg" -s "$R/run.sh" > "$R/log" 2>&1 || true
grep -E '^(ok|FAIL) ' "$R/log" || tail -40 "$R/log"
# No change was sent with an outdated serial, refused or repeated.
cancelled=$(grep -c "were cancelled\|compositor refused the display\|could not" "$R/log" || true)
echo "cancelled or refused changes: $cancelled"
cmp "$CFG" "$R/cfg.before" && echo "ok cfg.yaml is unchanged"
[ "$(cat "$R/result" 2>/dev/null)" = 0 ] && [ "$cancelled" = 0 ] && cmp -s "$CFG" "$R/cfg.before"
