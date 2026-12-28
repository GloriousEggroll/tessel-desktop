#!/bin/sh
# Issue #109 part 2 with the real tessel-displays --daemon in a PRIVATE nested
# headless tessel-wc (tools/headless.md): own XDG_RUNTIME_DIR, HOME and D-Bus.
# The saved primary output (DP-5, the TV) is missing when the daemon starts:
# nothing is made primary. When it is plugged in, the daemon makes it XWayland's
# primary output, trying again while XWayland does not know it yet; also after
# it is unplugged and plugged in again. Never touches the live session.
# XRANDR=fake (default): a fake xrandr on PATH that shows a new output only
# after a few queries, as XWayland does. XRANDR=real: the real xrandr against
# the nested compositor's own XWayland (only where no live session can be
# reached, e.g. a build chroot). Needs wtype, wlr-randr, jq, dbus-run-session.
# DISPLAYS and WC: a tessel-displays and a tessel-wc built elsewhere; R: a
# short private directory.
set -eu
AGENT=${AGENT:-displays-primary}
R=${R:-/run/user/1000/cbt/rust-$AGENT/p}
WC=${WC:-tessel-wc}
XRANDR=${XRANDR:-fake}
for tool in "$WC" wtype wlr-randr jq dbus-run-session; do
  command -v "$tool" > /dev/null || { echo "$tool is not installed"; exit 1; }
done
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
[ -n "${DISPLAYS:-}" ] || { (cd "$ROOT" && cargo build -q -p tessel-displays); DISPLAYS=${CARGO_TARGET_DIR:-$ROOT/target}/debug/tessel-displays; }
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/home/.config/tessel/displays" "$R/bin" "$R/x"; chmod 700 "$R/rt"
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
ln -s "$(command -v "$WC")" "$R/bin/tessel-wc"
if [ "$XRANDR" = fake ]; then
  # RandR shows an output only from its LAG-th query on after it appeared.
  cat > "$R/bin/xrandr" <<FAKE
#!/bin/sh
X="$R/x"; LAG=4
echo "\$(date +%T.%N | cut -c1-12) start \$*" >> "\$X/calls"
enabled=" \$(wlr-randr --json | jq -r '[.[] | select(.enabled) | .name] | join(" ")') "
for f in "\$X"/seen-*; do  # a gone output is new again next time; XWayland forgets its primary
  [ -e "\$f" ] || continue; o=\${f##*/seen-}
  case "\$enabled" in *" \$o "*) ;; *) rm -f "\$f"; [ "\$(cat "\$X/primary" 2>/dev/null)" = "\$o" ] && rm -f "\$X/primary";; esac
done
shown=""
for o in \$enabled; do
  n=\$(cat "\$X/seen-\$o" 2>/dev/null || echo 0)
  [ "\$1" = --query ] && { n=\$((n + 1)); echo \$n > "\$X/seen-\$o"; }
  [ \$n -ge \$LAG ] && shown="\$shown \$o"
done
echo "\$(cat /proc/\$PPID/comm) \$* (RandR shows:\$shown)" >> "\$X/calls"
case "\$1" in
--query)
  echo "Screen 0: minimum 16 x 16, current 1920 x 1080, maximum 32767 x 32767"
  for o in \$shown; do
    if [ "\$o" = "\$(cat "\$X/primary" 2>/dev/null)" ]; then echo "\$o connected primary 1920x1080+0+0 (normal) 0mm x 0mm"; else echo "\$o connected 1920x1080+0+0 (normal) 0mm x 0mm"; fi
  done ;;
--output)
  for o in \$shown; do [ "\$o" = "\$2" ] && { echo "\$2" > "\$X/primary"; exit 0; }; done
  echo "warning: output \$2 not found; ignoring" >&2 ;;  # and exits 0, as xrandr does
esac
FAKE
  chmod +x "$R/bin/xrandr"
else
  # The real xrandr, with who asked for what.
  real=$(command -v xrandr)
  printf '#!/bin/sh\n"%s" "$@"; s=$?\necho "$(cat /proc/$PPID/comm) $* (exit $s)" >> "%s/x/calls"\nexit $s\n' "$real" "$R" > "$R/bin/xrandr"
  chmod +x "$R/bin/xrandr"
fi
bind() { echo "<keybind key=\"$1\"><action name=\"$2\" output_name=\"$3\"/></keybind>"; }
{
  echo '<labwc_config><keyboard>'
  bind F3 VirtualOutputAdd DP-5
  bind F4 VirtualOutputRemove DP-5
  echo '</keyboard></labwc_config>'
} > "$R/cfg/rc.xml"
# Saved by Displays before identities were recorded: the TV on DP-5.
printf 'CALLBACK_CMD: "# tessel-displays primary output begin\\n# output: DP-5\\nif command -v xrandr >/dev/null 2>&1; then\\n  xrandr --output DP-5 --primary >/dev/null 2>&1 || true\\nfi\\n# tessel-displays primary output end"\nLOG_THRESHOLD: DEBUG\n' \
  > "$R/home/.config/tessel/displays/cfg.yaml"
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$R/rt":wayland-*) ;; *) exit 1;; esac
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" DBUS_SYSTEM_BUS_ADDRESS="\$DBUS_SESSION_BUS_ADDRESS"
if [ "$XRANDR" = fake ]; then export DISPLAY=\${DISPLAY:-:fake}; fi
[ -n "\${DISPLAY:-}" ] || { echo "FAIL no XWayland"; "$WC" --exit; exit 1; }
primary() {
  if [ "$XRANDR" = fake ]; then cat "$R/x/primary" 2>/dev/null || true
  else xrandr --query --current | awk '\$2 == "connected" && \$3 == "primary" { print \$1 }'; fi
}
# XWayland's primary output becomes "\$1" within 8 seconds.
expect() {
  i=0
  while [ "\$(primary)" != "\$1" ] && [ \$i -lt 80 ]; do sleep 0.1; i=\$((i + 1)); done
  found=\$(primary)
  if [ "\$found" = "\$1" ]; then echo "ok \$2 (after \${i}00 ms)"; else echo "FAIL \$2: primary '\$found', expected '\$1'"; failed=1; fi
}
tries() { cat "$R/x/calls" 2>/dev/null | grep -c -- "-displays --output DP-5 --primary" || true; }
failed=0
wtype -s 60000 & keyboard=\$!
"$DISPLAYS" --daemon > "$R/daemon.log" 2>&1 & daemon=\$!
sleep 2
if [ "\$(primary)" = "" ] && [ "\$(tries)" = 0 ]; then echo "ok the TV is missing at login: nothing is made primary"; else echo "FAIL primary '\$(primary)' with the TV missing"; failed=1; fi
wtype -k F3; expect "DP-5" "the TV is plugged in: it is XWayland's primary output"
echo "daemon tries so far: \$(tries)"
wtype -k F4; sleep 1.5
if [ "$XRANDR" = fake ]; then xrandr --query > /dev/null; fi  # XWayland drops the output and its primary
wtype -k F3; expect "DP-5" "unplugged and plugged in again: primary again"
echo "daemon tries in all: \$(tries)"
kill \$daemon; wait \$daemon || true
kill \$keyboard
echo \$failed > "$R/result"
"$WC" --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 HOME="$R/home" PATH="$R/bin:$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
  WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  timeout 90 dbus-run-session --config-file="$R/d.conf" -- "$WC" -C "$R/cfg" -s "$R/run.sh" > "$R/log" 2>&1 || true
grep -E '^(ok|FAIL|daemon tries)' "$R/log" || tail -40 "$R/log"
echo "-- daemon"; grep -iE "primary|xwayland|DISPLAY" "$R/daemon.log" || true
echo "-- environment"; cat "$R/home/.config/tessel-wc/environment" 2>/dev/null || echo "(none)"
[ "$(cat "$R/result" 2>/dev/null)" = 0 ]
