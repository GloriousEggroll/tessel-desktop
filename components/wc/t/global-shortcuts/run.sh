#!/bin/sh
# tessel-global-shortcuts-v1: keys reported to a client without the focus.
#   run.sh <tessel-wc> <wl-input-log> <xtest-send> <shortcuts-client> <mirror-client>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config, no
# D-Bus) with a fullscreen window that logs its keys and a client with
# shortcuts; XTEST sends the keys. Exit 77 (skipped) without Xwayland.
set -u
WC=$1 LOG_CLIENT=$2 XTEST=$3 CLIENT=$4 LOCK=$5
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-gs.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<EOX
<labwc_config><keyboard>
  <keybind key="C-k"><action name="Execute" command="touch $D/keybind"/></keybind>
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
	echo "== \$1" >> "$D/win.log"; echo "== \$1" >> "$D/gs.log"; shift
	"$XTEST" keys "\$@" sync >> "$D/xtest.log" 2>&1
}
"$XTEST" keys +Shift_L -Shift_L sync
"$LOG_CLIENT" >> "$D/win.log" 2>&1 &
wait_for '^ready' "$D/win.log"
"$CLIENT" talk v 0 1 mute m 2 0 pad KP_1 0 1 ctrl Control_R 0 0 \
	shift b 0 1 shiftb b 1 1 bound k 2 1 \
	>> "$D/gs.log" 2>&1 &
wait_for '^ready' "$D/gs.log"
keys plain +v sync -v
keys sprint +Shift_L sync +v sync -v sync -Shift_L
keys exclusive +Control_L +m sync -m -Control_L
keys modfirst +Control_L +m sync -Control_L sync -m
keys exact +Control_L +Alt_L +m -m -Alt_L -Control_L
keys bare +m -m
keys modifier +Control_R sync -Control_R
keys more +b -b +Shift_L sync +b -b -Shift_L
keys keypad +KP_End -KP_End
keys keybind +Control_L +k -k -Control_L
# The key held while the session gets locked is still released. It is
# pressed (its connection closed, the key stays down) before the lock starts:
# sent alongside the lock, it landed in the step before or after the lock.
keys held +v sync close
mkfifo "$D/unlock"
"$LOCK" lock < "$D/unlock" > "$D/lock.log" 2>&1 &
exec 3> "$D/unlock"
wait_for '^locked' "$D/lock.log"
keys locked +v -v +Control_L +m -m -Control_L
echo >&3
exec 3>&-
sleep 0.5
keys unlocked +v -v
keys end +a -a
"$WC" --exit
EOX
chmod +x "$D/session.sh"

session() {
	env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
		WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
		${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} "$@" \
		timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
}
fail=0
# What log $1 has in step $2, on one line
seg() {
	awk -v m="== $2" '$0 == m { f = 1; next } /^== / { f = 0 } f' "$D/$1.log" \
		| grep -E "$3" | tr '\n' ',' | sed 's/,$//'
}
check() { # step, what the shortcuts client got, keys the window got
	got=$(seg gs "$1" .); win=$(seg win "$1" '^key ')
	if [ "$got" = "$2" ] && [ "$win" = "$3" ]; then
		echo "ok   $1"
	else
		echo "FAIL $1: shortcuts '$got' (expected '$2'), window '$win' (expected '$3')"
		fail=1
	fi
}
session
rc=$?
[ $rc -eq 0 ] || { echo "FAIL compositor exit $rc"; fail=1; }
check plain "talk pressed,talk released" "key 47 1,key 47 0"
check sprint "talk pressed,talk released" "key 42 1,key 47 1,key 47 0,key 42 0"
check exclusive "mute pressed,mute released" "key 29 1,key 29 0"
check modfirst "mute pressed,mute released" "key 29 1,key 29 0"
check exact "" "key 29 1,key 56 1,key 50 1,key 50 0,key 56 0,key 29 0"
check bare "" "key 50 1,key 50 0"
check modifier "ctrl pressed,ctrl released" "key 97 1,key 97 0"
check more "shift pressed,shift released,shiftb pressed,shiftb released" \
	"key 48 1,key 48 0,key 42 1,key 48 1,key 48 0,key 42 0"
check keypad "pad pressed,pad released" "key 79 1,key 79 0"
check keybind "" "key 29 1,key 29 0"
[ -e "$D/keybind" ] || { echo "FAIL the key binding did not run"; fail=1; }
[ "$(seg gs held pressed)" = "talk pressed" ] && [ "$(seg win held '^key ')" = "key 47 1" ] \
	|| { echo "FAIL held: shortcuts '$(seg gs held .)', window '$(seg win held '^key ')'"; fail=1; }
check unlocked "talk pressed,talk released" "key 47 1,key 47 0"
locked=$(seg gs locked 'pressed')
[ -z "$locked" ] || { echo "FAIL pressed while locked: $locked"; fail=1; }
grep -q '^locked' "$D/lock.log" || { echo "FAIL the session was not locked"; fail=1; }
[ "$(grep -c pressed "$D/gs.log")" = "$(grep -c released "$D/gs.log")" ] \
	|| { echo "FAIL a press without a release"; fail=1; }

# v while a Cyrillic layout is active: the key of the other layout
rm -f "$D/win.log" "$D/gs.log" "$D/unlock" "$D/lock.log"
session XKB_DEFAULT_LAYOUT=ru,us
[ "$(seg gs plain .)" = "talk pressed,talk released" ] \
	|| { echo "FAIL layout ru,us: '$(seg gs plain .)'"; fail=1; }

if [ $fail -ne 0 ]; then
	echo "--- window:"; cat "$D/win.log"
	echo "--- shortcuts:"; cat "$D/gs.log"
	echo "--- xtest:"; cat "$D/xtest.log"
	echo "--- compositor:"; tail -n 30 "$D/wc.log"
fi
exit $fail
