#!/bin/sh
# tessel-displays --daemon in a PRIVATE nested headless tessel-wc with two outputs
# (tools/headless.md): own XDG_RUNTIME_DIR, HOME and D-Bus. Never touches the
# live session. Prints each resulting layout, so another daemon can be compared:
#   DAEMON="/usr/bin/way-displays" SOCK=way-displays.sock CONF=way-displays run_daemon_headless.sh
set -eu
R=${RUNROOT:-/run/user/1000/cbt/rust-${AGENT:-displays-daemon}}/${SOCK:-tessel}
rm -rf "$R"; mkdir -p "$R/rt" "$R/cfg" "$R/home" "$R/tmp"; chmod 700 "$R/rt"
# The nested tessel-wc's own rc.xml: the daemon keeps each screen's adaptive sync mode in it.
printf '<labwc_config>\n</labwc_config>\n' > "$R/cfg/rc.xml"
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
if [ -z "${DAEMON:-}" ]; then
    (cd "$ROOT" && cargo build -q -p tessel-displays)
    DAEMON="${CARGO_TARGET_DIR:-$ROOT/target}/debug/tessel-displays --daemon"
fi
SOCK=${SOCK:-tessel-displays.sock}
CONF=${CONF:-tessel/displays}
sed -e "s|<listen>.*</listen>|<listen>unix:tmpdir=$R</listen>|" -e "/<standard_session_servicedirs/d" /usr/share/dbus-1/session.conf > "$R/d.conf"
cat > "$R/ipc.py" <<PY
import socket,sys
s=socket.socket(socket.AF_UNIX); s.settimeout(8); s.connect("$R/rt/$SOCK")
s.sendall(sys.argv[1].encode().decode('unicode_escape').encode())
out=b""
while True:
    d=s.recv(65536)
    if not d: break
    out+=d
sys.stdout.write(out.decode())
PY
cat > "$R/run.sh" <<RUN
#!/bin/sh
case "\$XDG_RUNTIME_DIR:\$WAYLAND_DISPLAY" in /run/user/1000:*|*:) tessel-wc --exit; exit 1;; esac
export HOME="$R/home" XDG_CONFIG_HOME="$R/home/.config" PATH="\$PATH"
C="\$XDG_CONFIG_HOME/$CONF"; mkdir -p "\$C"
cat > "\$C/cfg.yaml" <<'YAML'
ARRANGE: ROW
ALIGN: MIDDLE
ORDER:
- HEADLESS-2
- HEADLESS-1
SCALE:
  HEADLESS-2: 2
TRANSFORM:
  HEADLESS-1: 90
VRR_OFF:
- '!^HEADLESS'
LOG_THRESHOLD: INFO
CALLBACK_CMD: 'echo "\${CALLBACK_LEVEL}" >> $R/tmp/callback'
YAML
layout() { sleep 2; echo "== \$1"; wlr-randr --json | python3 -I -c '
import json,sys
for o in sorted(json.load(sys.stdin),key=lambda o:o["name"]):
    p=o.get("position") or {}
    print(o["name"],"on" if o["enabled"] else "off",o.get("scale"),o.get("transform"),p.get("x"),p.get("y"),o.get("adaptive_sync"))'; }
ipc() { python3 -I "$R/ipc.py" "\$1"; }
# Each screen's adaptive sync: rc.xml block, then the daemon's VRR_MODE and VRR_CAPABLE.
vrr() { sleep 1; echo "== \$1"; python3 -I -c '
import re,sys
text=open(sys.argv[1]).read()
block=re.search(r"adaptive sync begin -->(.*?)<!-- tessel-displays adaptive sync end",text,re.S)
for name,mode in re.findall(r"name=\"([^\"]+)\" mode=\"([^\"]+)\"",block.group(1) if block else ""): print(name,"rc.xml",mode)' "$R/cfg/rc.xml"
  ipc 'OP: GET\n' | python3 -I -c '
import re,sys
name=None
for line in sys.stdin:
    m=re.match(r"\s*-?\s*(NAME|VRR_MODE|VRR_CAPABLE): (.*)",line)
    if not m: continue
    if m.group(1)=="NAME": name=m.group(2)
    elif name and name.startswith("HEADLESS"): print(name,m.group(1),m.group(2))'; }
$DAEMON > "$R/tmp/daemon.log" 2>&1 &
D=\$!
layout "file: row, middle, order, scale, rotation"
vrr "VRR_OFF !^HEADLESS: both off"
ipc 'OP: CFG_SET\nCFG:\n  VRR_ALWAYS:\n  - HEADLESS-2\n' > /dev/null
vrr "CFG_SET VRR_ALWAYS HEADLESS-2: VRR_OFF still wins"
ipc 'OP: CFG_DEL\nCFG:\n  VRR_OFF:\n  - "!^HEADLESS"\n' > /dev/null
vrr "CFG_DEL VRR_OFF: HEADLESS-1 off (in no list), HEADLESS-2 always"
ipc 'OP: CFG_SET\nCFG:\n  VRR_AUTO:\n  - HEADLESS-1\n' > /dev/null
vrr "CFG_SET VRR_AUTO HEADLESS-1: HEADLESS-1 automatic"
ipc 'OP: GET\n' > "$R/tmp/get"
ipc 'OP: CFG_SET\nCFG:\n  ARRANGE: COLUMN\n  ALIGN: RIGHT\n  SCALE:\n    HEADLESS-1: 1.5\n' > "$R/tmp/set"
layout "CFG_SET: column, right, new scale"
ipc 'OP: CFG_DEL\nCFG:\n  SCALE:\n    HEADLESS-1: 1\n  TRANSFORM:\n    HEADLESS-1: 90\n' > "$R/tmp/del"
layout "CFG_DEL: scale and rotation removed"
ipc 'OP: CFG_SET\nCFG:\n  DISABLED:\n    HEADLESS-2:\n' > /dev/null
layout "CFG_SET: HEADLESS-2 disabled"
ipc 'OP: CFG_DEL\nCFG:\n  DISABLED:\n    HEADLESS-2:\n' > /dev/null
layout "CFG_DEL: HEADLESS-2 enabled again"
# Global Settings sends every saved rule back on each Apply: HEADLESS-2 must stay on.
RULE='OP: CFG_SET\nCFG:\n  DISABLED:\n    "!^HEADLESS-2":\n      IF:\n      - LID: CLOSED\n'
ipc "\$RULE" > /dev/null
layout "CFG_SET: conditional rule added, HEADLESS-2 stays on"
ipc "\$RULE" > /dev/null
layout "CFG_SET: same rule sent again, HEADLESS-2 stays on"
ipc 'OP: CFG_DEL\nCFG:\n  DISABLED:\n    "!^HEADLESS-2":\n' > /dev/null
layout "CFG_DEL: conditional rule removed"
ipc 'OP: CFG_WRITE\n' > "$R/tmp/write"
cp "\$C/cfg.yaml" "$R/tmp/written.yaml"
wlr-randr --output HEADLESS-1 --pos 5000,5000 >/dev/null
layout "another client moved HEADLESS-1: put back"
sed -i 's/ARRANGE: .*/ARRANGE: ROW/; s/ALIGN: .*/ALIGN: TOP/' "\$C/cfg.yaml"
layout "file edited: row, top"
kill \$D; wait \$D 2>/dev/null
echo "daemon exit \$?" > "$R/tmp/exit"
tessel-wc --exit
RUN
chmod +x "$R/run.sh"
env -i GDK_DEBUG=no-portals GIO_USE_VFS=local GTK_USE_PORTAL=0 HOME="$R/home" PATH="$PATH" XDG_RUNTIME_DIR="$R/rt" TMPDIR="$R" \
  WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
  timeout 120 dbus-run-session --config-file="$R/d.conf" -- tessel-wc -C "$R/cfg" -s "$R/run.sh" > "$R/tessel-wc.log" 2>&1 || true
grep '==\|^HEADLESS' "$R/tessel-wc.log"
echo "$R"
