#!/bin/sh
# Issue #128: a layer-shell popup with the keyboard whose client hangs.
#   run.sh <tessel-wc> <wl-input-log> <xtest-send> <hung-layer-client>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config, no
# D-Bus) with a normal window that logs its keys and a popup as Tessel's tray
# popups make them (a click-catcher, then the popup with on-demand keyboard
# focus). The popup is stopped with SIGSTOP; XTEST sends the keys. Then:
#   - the compositor's own key bindings still run;
#   - once the client has not answered a ping for a while, the next key takes
#     the keyboard from its layer surfaces and they stop catching the
#     pointer, so the window gets the keys again;
#   - after SIGCONT the client is still connected, its surfaces are back and
#     catch the pointer again, and the keyboard stays with the window.
# Exit 77 (skipped) without Xwayland.
set -u
WC=$1 LOG_CLIENT=$2 XTEST=$3 CLIENT=$4
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-hl.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<EOX
<labwc_config><keyboard>
  <keybind key="C-k"><action name="Execute" command="touch $D/keybind"/></keybind>
  <keybind key="W-j"><action name="Execute" command="touch $D/superbind"/></keybind>
</keyboard></labwc_config>
EOX
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOX
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
wait_for() {
	i=0
	until grep -q "\$1" "\$2" 2>/dev/null; do
		i=\$((i + 1)); [ \$i -gt 100 ] && break; sleep 0.1
	done
}
# Both logs get the marker of a step, then the keys are sent
keys() {
	echo "== \$1" >> "$D/win.log"; echo "== \$1" >> "$D/popup.log"; shift
	"$XTEST" keys "\$@" sync >> "$D/xtest.log" 2>&1
}
"$XTEST" keys +Shift_L -Shift_L sync
"$LOG_CLIENT" window >> "$D/win.log" 2>&1 &
wait_for '^ready' "$D/win.log"
"$CLIENT" \${HUNG_LAYER_CLIENT_ARGS:-} >> "$D/popup.log" 2>&1 &
popup=\$!
wait_for '^ready' "$D/popup.log"
wait_for '^focus 1' "$D/popup.log"
keys responsive +b -b
kill -STOP \$popup
keys stopped +b -b
keys keybind +Control_L +k -k -Control_L
keys superbind +Super_L +j -j -Super_L
# Longer than the ping timeout: the next key notices that it went unanswered
sleep 4
keys hung +b -b
sleep 1
keys after +b -b
kill -CONT \$popup
sleep 1
keys resumed +c -c
kill -0 \$popup 2>/dev/null && echo alive >> "$D/popup.log"
# A click (then the end marker a): the popup is back and catches it
echo "== end" >> "$D/win.log"; echo "== end" >> "$D/popup.log"
"$XTEST" >> "$D/xtest.log" 2>&1
"$WC" --exit
EOX
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} ${HUNG_LAYER_CLIENT_ARGS:+HUNG_LAYER_CLIENT_ARGS="$HUNG_LAYER_CLIENT_ARGS"} \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?
fail=0
[ $rc -eq 0 ] || { echo "FAIL compositor exit $rc"; fail=1; }
# What log $1 has in step $2, on one line
seg() {
	awk -v m="== $2" '$0 == m { f = 1; next } /^== / { f = 0 } f' "$D/$1.log" \
		| grep -E "$3" | tr '\n' ',' | sed 's/,$//'
}
check() { # step, what the popup got, what the window got
	got=$(seg popup "$1" '^(key|focus|closed)'); win=$(seg win "$1" '^(key|focus)')
	if [ "$got" = "$2" ] && [ "$win" = "$3" ]; then
		echo "ok   $1"
	else
		echo "FAIL $1: popup '$got' (expected '$2'), window '$win' (expected '$3')"
		fail=1
	fi
}
check responsive "key 48 1,key 48 0" ""
[ -e "$D/keybind" ] && echo "ok   keybind" || { echo "FAIL the key binding did not run"; fail=1; }
[ -e "$D/superbind" ] && echo "ok   superbind" || { echo "FAIL the Super key binding did not run"; fail=1; }
# What the stopped popup gets is printed after SIGCONT, after later markers:
# count its keys instead. It got b while responsive and once stopped, then
# Ctrl and Super of the bindings, and nothing once it lost the keyboard.
window_only() { # step, keys the window got
	win=$(seg win "$1" '^(key|focus)')
	if [ "$win" = "$2" ]; then
		echo "ok   $1"
	else
		echo "FAIL $1: window '$win' (expected '$2')"
		fail=1
	fi
}
window_only after "key 48 1,key 48 0"
window_only resumed "key 46 1,key 46 0"
b=$(grep -c '^key 48 1' "$D/popup.log")
[ "$b" = 2 ] && echo "ok   popup keys" || { echo "FAIL the popup got b $b times (expected 2)"; fail=1; }
grep -q '^focus 0' "$D/popup.log" && echo "ok   popup lost the keyboard" \
	|| { echo "FAIL the popup kept the keyboard"; fail=1; }
[ -n "$(seg popup end '^click')" ] && [ -z "$(seg win end '^button')" ] && echo "ok   popup shown again" \
	|| { echo "FAIL after SIGCONT the popup did not catch the click"; fail=1; }
grep -q '^alive' "$D/popup.log" && echo "ok   alive" || { echo "FAIL the popup's client did not survive"; fail=1; }
grep -q 'hung-layer-clie.*did not answer' "$D/wc.log" && echo "ok   logged the hang" \
	|| { echo "FAIL no log line for the hang"; fail=1; }
grep -q 'hung-layer-clie.*answers again' "$D/wc.log" && echo "ok   logged the recovery" \
	|| { echo "FAIL no log line for the recovery"; fail=1; }
if [ "${HUNG_LAYER_REPORT:-}" ] || [ $fail -ne 0 ]; then
	echo "--- window:"; cat "$D/win.log"
	echo "--- popup:"; cat "$D/popup.log"
	echo "--- compositor (layer, focus, ping):"
	grep -iE 'layer|focus|answer|error' "$D/wc.log" | tail -n 60
fi
exit $fail
