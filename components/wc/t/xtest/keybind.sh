#!/bin/sh
# Issue #70: keys sent through XTEST (Steam Input's Guide chords, xdotool)
# must work compositor keybindings as a physical keyboard does, also when
# the modifier and the key come from different X clients (Xwayland gives
# each one an EIS connection of its own), and must leave no modifier held.
#   keybind.sh <tessel-wc> <wl-input-log> <xtest-send>
# Runs a private headless tessel-wc (own XDG_RUNTIME_DIR, HOME and config,
# no D-Bus) with two Wayland windows that log their keyboard input and
# focus, and sends keys through XTEST. Exit 77 (skipped) without Xwayland.
set -u
WC=$1 LOG_CLIENT=$2 XTEST=$3
XWL=${WLR_XWAYLAND:-/usr/bin/Xwayland}
if [ ! -x "$XWL" ]; then
	echo "skipped: no $XWL"
	exit 77
fi

D=$(mktemp -d "${TMPDIR:-/tmp}/wc-xtkb.XXXXXX") || exit 1
trap 'rm -rf "$D"' EXIT
mkdir -p "$D/rt" "$D/home" "$D/cfg"
chmod 700 "$D/rt"
cat > "$D/cfg/rc.xml" <<EOF
<labwc_config>
  <keyboard>
    <keybind key="A-Tab"><action name="NextWindow"/></keybind>
    <keybind key="C-A-y"><action name="Execute" command="touch $D/fired-cay"/></keybind>
    <keybind key="W-y"><action name="Execute" command="touch $D/fired-wy"/></keybind>
    <keybind key="A-u"><action name="Execute" command="touch $D/stuck-au"/></keybind>
  </keyboard>
</labwc_config>
EOF
: > "$D/cfg/autostart"

cat > "$D/session.sh" <<EOF
#!/bin/sh
# Never act on a real session
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in "$D/rt":wayland-*) ;; *) exit 1;; esac
wait_ready() {
	i=0
	until grep -q '^ready' "\$1" 2>/dev/null; do
		i=\$((i + 1)); [ \$i -gt 100 ] && break; sleep 0.1
	done
}
mark() {
	echo "== \$1" >> "$D/a.log"; echo "== \$1" >> "$D/b.log"
}
send() {
	"$XTEST" keys "\$@" >> "$D/xtest.log" 2>&1 || echo "xtest-send \$* failed" >> "$D/xtest.log"
	sleep 0.5
}
# Only our own Xwayland (its environment has this XDG_RUNTIME_DIR). It
# inherits the compositor's blocked SIGTERM: a crash, then.
kill_xwayland() {
	for p in /proc/[0-9]*; do
		[ "\$(cat \$p/comm 2>/dev/null)" = Xwayland ] || continue
		if tr '\\0' '\\n' < \$p/environ 2>/dev/null | grep -qx "XDG_RUNTIME_DIR=$D/rt"; then
			echo "killing Xwayland \${p#/proc/}" >> "$D/xtest.log"
			kill -KILL \${p#/proc/}
		fi
	done
}
# The XTEST keyboard exists from here on: the windows get a wl_keyboard
send +Shift_L -Shift_L sync
: > "$D/a.log"; : > "$D/b.log"
mark start
"$LOG_CLIENT" first >> "$D/a.log" 2>&1 &
a=\$!
wait_ready "$D/a.log"
"$LOG_CLIENT" second >> "$D/b.log" 2>&1 &
b=\$!
wait_ready "$D/b.log"
sleep 0.5
# Alt+Tab from one X client, as fast as Steam sends it
mark alttab
send +Alt_L +Tab -Tab -Alt_L sync
# Alt from one X client, Tab from another
mark split
send @1 +Alt_L sync @2 +Tab -Tab sync @1 -Alt_L sync
# Other keybindings of rc.xml
mark keybind
send +Control_L +Alt_L +y -y -Alt_L -Control_L sync
send @1 +Super_L sync @2 +y -y sync @1 -Super_L sync
# Xwayland keeps its EIS connections when X clients go away (an X client
# that exits with Alt held leaves it held, as in X11), but when a
# connection goes away (Xwayland exits) its keys must not stay held
mark gone
send +Alt_L sync
mark kill
kill_xwayland
sleep 1
# A new Xwayland, a new XTEST keyboard: let the windows bind it first
send +Shift_L -Shift_L sync
mark after
send +u -u sync
mark end
send +a -a sync
i=0
while kill -0 \$b 2>/dev/null; do
	i=\$((i + 1)); [ \$i -gt 50 ] && { kill \$b; break; }; sleep 0.1
done
kill \$a 2>/dev/null
"$WC" --exit
EOF
chmod +x "$D/session.sh"

env -i PATH=/usr/bin:/bin HOME="$D/home" XDG_RUNTIME_DIR="$D/rt" XDG_CONFIG_HOME="$D/home/.config" \
	WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
	${WLR_XWAYLAND:+WLR_XWAYLAND=$WLR_XWAYLAND} \
	timeout 90 "$WC" -d -C "$D/cfg" -s "$D/session.sh" > "$D/wc.log" 2>&1
rc=$?

echo "--- compositor exit $rc; X clients:"; cat "$D/xtest.log" 2>/dev/null
echo "--- window 'first':"; cat "$D/a.log" 2>/dev/null
echo "--- window 'second':"; cat "$D/b.log" 2>/dev/null
echo "--- compositor log (xwayland-eis, keybinds):"
grep -i "eis\|xtest\|keybind\|matched\|xwayland/server" "$D/wc.log" | tail -n 40

# Lines of window $1's log between "== $2" and the next marker
seg() {
	awk -v m="== $2" '$0 == m { f = 1; next } /^== / { f = 0 } f' "$D/$1.log"
}
fail=0
ok() { echo "ok: $1"; }
bad() { echo "FAIL: $1"; fail=1; }
check() { # check WINDOW PHASE REGEX MESSAGE
	if seg "$1" "$2" | grep -Eq "$3"; then ok "$4"; else bad "$4 (no '$3' in $1/$2)"; fi
}
check_not() {
	if seg "$1" "$2" | grep -Eq "$3"; then bad "$4 ('$3' in $1/$2)"; else ok "$4"; fi
}

check b start '^focus 1$' "the second window had the keyboard focus"
check a alttab '^focus 1$' "Alt+Tab from one X client switched to the other window"
check_not b alttab '^key 15 ' "the Tab of that Alt+Tab did not reach the window"
check b split '^focus 1$' "Alt and Tab from two X clients switched back"
check_not a split '^key 15 ' "the Tab of the two-client Alt+Tab did not reach the window"
check b split '^mods 8 0$' "the unfocused window saw Alt held (the shell's switcher watches it)"
if [ -e "$D/fired-cay" ]; then ok "C-A-y from one X client ran its rc.xml action"
else bad "C-A-y from one X client did not run its rc.xml action"; fi
if [ -e "$D/fired-wy" ]; then ok "Super and y from two X clients ran W-y's rc.xml action"
else bad "Super and y from two X clients did not run W-y's rc.xml action"; fi
check_not b keybind '^key 21 ' "the y of the keybindings did not reach the window"
check b gone '^mods 8 1$' "Alt was held before Xwayland went away"
check b kill '^mods 0 1$' "Alt was released when Xwayland's EIS connection went away"
if [ -e "$D/stuck-au" ]; then bad "u after that ran A-u: Alt stayed held"
else ok "u after that did not run A-u"; fi
check b after '^key 22 1$' "u reached the window as a plain key"
last=$(grep '^mods' "$D/b.log" | tail -n 1)
if [ "$last" = "mods 0 1" ]; then ok "no modifier held at the end"
else bad "modifiers at the end: '$last'"; fi
check b end '^key 30 0$' "the end marker reached the window"
exit $fail
