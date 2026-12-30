#!/bin/sh
# Issue #128: a bound key whose release never comes (a device or driver that
# drops it) ran its binding forever, e.g. the brightness key re-showing the
# brightness indicator. Typing on another keyboard must stop the repeat, and
# a binding that repeats for 10 s is logged with its key and device.
#   run.sh <tessel-wc> <xtest-send>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config, no
# D-Bus). Each X connection's XTEST keyboard stands for a physical keyboard.
# Exit 77 (skipped) without Xwayland.
set -u
WC=$1 XTEST=$2
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-sr.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<EOX
<labwc_config>
  <keyboard>
    <keybind key="XF86MonBrightnessUp"><action name="Execute" command="sh -c 'echo up >> $D/count'"/></keybind>
  </keyboard>
</labwc_config>
EOX
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOX
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
count() { wc -l < "$D/count" 2>/dev/null || echo 0; }
"$XTEST" keys +Shift_L -Shift_L sync
# Keyboard 1 presses the key and never releases it while the test runs
# (xtest-send keeps its connections open until it ends): 18 s of syncs.
"$XTEST" keys @1 +XF86MonBrightnessUp \$(seq 60 | sed 's/.*/sync/') -XF86MonBrightnessUp sync > "$D/hold.log" 2>&1 &
sleep 1.5
echo "held \$(count)" >> "$D/counts"
sleep 10
echo "long \$(count)" >> "$D/counts"
# Another keyboard types a key: the repeat stops
"$XTEST" keys @2 +a -a sync
sleep 0.3
echo "typed \$(count)" >> "$D/counts"
sleep 1.5
echo "later \$(count)" >> "$D/counts"
wait
"$WC" --exit
EOX
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?
fail=0
[ $rc -eq 0 ] || { echo "FAIL compositor exit $rc"; fail=1; }
get() { awk -v k="$1" '$1 == k { print $2 }' "$D/counts" 2>/dev/null; }
held=$(get held) long=$(get long) typed=$(get typed) later=$(get later)
echo "binding ran: held ${held:-?}, after 11.5 s ${long:-?}, typed ${typed:-?}, 1.5 s later ${later:-?}"
[ "${held:-0}" -ge 3 ] && echo "ok   a held key repeats its binding" \
	|| { echo "FAIL the held key did not repeat"; fail=1; }
[ "${long:-0}" -gt "${held:-0}" ] && echo "ok   it keeps repeating while held" \
	|| { echo "FAIL the repeat stopped by itself"; fail=1; }
[ -n "$later" ] && [ "$later" = "$typed" ] && echo "ok   a key typed on another keyboard stops the repeat" \
	|| { echo "FAIL the binding kept repeating after a key on another keyboard"; fail=1; }
grep -q "key binding of XF86MonBrightnessUp .* repeats for 10 s" "$D/wc.log" && echo "ok   logged" \
	|| { echo "FAIL no log line for the long repeat"; fail=1; }
if [ $fail -ne 0 ]; then
	echo "--- xtest:"; cat "$D/hold.log"
	echo "--- compositor (tail):"; grep -iE 'repeat|keyboard|eis|error' "$D/wc.log" | tail -n 30
fi
exit $fail
