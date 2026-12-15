#!/bin/sh
# Issue #89 with the real tessel-displays --daemon in a PRIVATE nested headless
# tessel-wc (tools/headless.md): own XDG_RUNTIME_DIR, HOME and D-Bus. A laptop
# panel saved as off comes on when the only monitor is unplugged, also after a
# restart of the daemon and beside a monitor that cannot be turned on, and goes
# off again with the monitor back; cfg.yaml stays as it is. Never touches the
# live session. Needs wtype, wlr-randr, jq and a tessel-wc with
# WLR_HEADLESS_REFUSE.
# DISPLAYS and WC: a tessel-displays and a tessel-wc built elsewhere (e.g. in a
# build chroot); R: a short private directory.
set -eu
AGENT=${AGENT:-displays-last}
R=${R:-/run/user/1000/cbt/rust-$AGENT/s}
WC=${WC:-tessel-wc}
for tool in "$WC" wtype wlr-randr jq dbus-run-session; do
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
  bind F1 VirtualOutputAdd eDP-1
  bind F2 VirtualOutputRemove HEADLESS-1
  bind F3 VirtualOutputAdd DP-5
  bind F4 VirtualOutputRemove DP-5
  bind F5 VirtualOutputAdd REFUSED
  echo '</keyboard></labwc_config>'
} > "$R/cfg/rc.xml"
CFG=$R/home/.config/tessel/displays/cfg.yaml
printf 'DISABLED:\n  eDP-1:\nCALLBACK_CMD: ""\nLOG_THRESHOLD: INFO\n' > "$CFG"
cp "$CFG" "$R/cfg.before"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$R/rt":wayland-*) ;; *) exit 1;; esac
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS"
on() { wlr-randr --json | jq -r '[.[] | select(.enabled) | .name] | sort | join(" ")'; }
# The outputs that are on become "\$1" and stay so.
expect() {
  i=0
  while [ "\$(on)" != "\$1" ] && [ \$i -lt 50 ]; do sleep 0.1; i=\$((i + 1)); done
  sleep 0.7
  found=\$(on)
  if [ "\$found" = "\$1" ]; then echo "ok \$2"; else echo "FAIL \$2: on: '\$found', expected '\$1'"; failed=1; fi
}
failed=0
wtype -s 60000 & keyboard=\$!
"$DISPLAYS" --daemon & daemon=\$!
sleep 1
wtype -k F1; expect "HEADLESS-1" "docked: the panel is off, as saved"
wtype -k F2; expect "eDP-1" "the monitor is unplugged: the panel is on"
kill \$daemon; wait \$daemon
"$DISPLAYS" --daemon & daemon=\$!
sleep 1; expect "eDP-1" "still on after a restart"
wtype -k F3; expect "DP-5" "a monitor is back: the panel is off again"
wtype -k F4; expect "eDP-1" "and on without it"
wtype -k F5; expect "eDP-1" "a monitor that does not come on leaves the panel on"
kill \$daemon; wait \$daemon
kill \$keyboard
echo \$failed > "$R/result"
"$WC" --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 HOME="$R/home" PATH="$R/bin:$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
  WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_REFUSE=REFUSED \
  timeout 90 dbus-run-session --config-file="$R/d.conf" -- "$WC" -C "$R/cfg" -s "$R/run.sh" > "$R/log" 2>&1 || true
grep -E '^(ok|FAIL) ' "$R/log" || tail -40 "$R/log"
# Refused changes are not tried over and over.
refused=$(grep -c "could not set\|refused the display layout" "$R/log" || true)
echo "refused changes: $refused"
cmp "$CFG" "$R/cfg.before" && echo "ok cfg.yaml is unchanged"
[ "$(cat "$R/result" 2>/dev/null)" = 0 ] && [ "$refused" -le 6 ] && cmp -s "$CFG" "$R/cfg.before"
