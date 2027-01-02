#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/window-pid/run.sh, run as the session command of a private
headless tessel-wc with Xwayland: every entry of the control socket request
"windows" carries "pid" (the window's client process: the Wayland client, or
the X11 window's _NET_WM_PID, never Xwayland's own) and "xwayland". A Wayland
window ("browser") and an X11 window ("game"), each made the active window in
turn as the dock does (wlr-foreign-toplevel activate); GPU Screen Recorder
names a replay after the active entry's title and pid.
Prints "ok: …" / "FAIL: …"; exits 1 on a failure.
    check.py <dnd-switch-client> <wine-window> <directory for logs>"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

CLIENT, WINE, LOGS = sys.argv[1:4]
RUNTIME, DISPLAY = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
SOCKET = os.path.join(RUNTIME, f"tessel-tiling-{DISPLAY}.sock")
failures = 0


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition else f" ({detail})"), flush=True)
    failures += not condition


def until(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.03)
    return bool(condition())


def request(command):
    reply_dir = tempfile.mkdtemp(prefix="wp-", dir=RUNTIME)
    path = os.path.join(reply_dir, "r")
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
            s.bind(path)
            s.settimeout(2)
            s.sendto(command.encode(), SOCKET)
            return json.loads(s.recv(65536))
    finally:
        os.unlink(path)
        os.rmdir(reply_dir)


def windows():
    return {w["app_id"]: w for w in request("windows")["windows"]}


class Client:
    def __init__(self, name, *command):
        self.name = name
        self.path = f"{LOGS}/{name}.log"
        self.log = open(self.path, "w")
        self.process = subprocess.Popen(list(command), stdin=subprocess.PIPE, stdout=self.log, text=True)
        if not until(lambda: "ready" in self.lines(), 10):
            raise SystemExit(f"{name} did not start: {self.lines()}")

    def lines(self):
        with open(self.path) as file:
            return file.read().splitlines()

    def do(self, command, seconds=5):
        count = self.lines().count("ok")
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        if not until(lambda: self.lines().count("ok") > count, seconds):
            raise SystemExit(f"{self.name}: no answer to {command}")

    def end(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            try:
                self.process.wait(5)
            except subprocess.TimeoutExpired:
                self.process.kill()


def activate(app_id):
    """As the dock and Alt+Tab do: wlr-foreign-toplevel activate"""
    switcher = Client("switcher", CLIENT, "overlay")
    switcher.do("close")
    switcher.do(f"activate {app_id}")
    switcher.end()
    return until(lambda: windows().get(app_id, {}).get("active") is True)


# Virtual input devices first: the clients need a seat with a pointer
devices = Client("input", CLIENT, "input", "1280", "720")
browser = Client("browser", CLIENT, "window", "browser", "48", "float")
time.sleep(0.3)
game = Client("game", WINE, "game")
try:
    check(until(lambda: {"browser", "game"} <= windows().keys()), "both windows are listed", windows())
    seen = windows()
    compositor_pid = request("status")["compositor_pid"]
    for app_id, client, xwayland in (("browser", browser, False), ("game", game, True)):
        entry = seen.get(app_id, {})
        check(entry.get("pid") == client.process.pid, f"{app_id}: pid is its client's",
              f"{entry.get('pid')} != {client.process.pid}")
        check(entry.get("xwayland") is xwayland, f"{app_id}: xwayland is {str(xwayland).lower()}", entry.get("xwayland"))
        check(entry.get("pid") != compositor_pid, f"{app_id}: pid is not the compositor's", compositor_pid)
    for app_id, client in (("browser", browser), ("game", game), ("browser", browser)):
        check(activate(app_id), f"{app_id} activated", windows())
        active = [w for w in request("windows")["windows"] if w.get("active")]
        check(len(active) == 1 and active[0]["app_id"] == app_id and active[0]["pid"] == client.process.pid
              and active[0]["title"] == app_id,
              f"{app_id} active: the one active entry has its title and pid", active)
finally:
    for client in (game, browser, devices):
        client.end()
sys.exit(1 if failures else 0)
