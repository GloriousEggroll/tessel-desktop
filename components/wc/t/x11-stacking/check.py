#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/x11-stacking/run.sh, run as the session command of a private
headless tessel-wc with one 1280x720 output, two workspaces and Xwayland: what
X11 programs read of the windows follows the compositor. GPU Screen Recorder
(gsr-ui) names a replay after the game from the X11 window under the X pointer
(in the X stacking order) or with the X input focus, and its _NET_WM_PID; other
programs read _NET_ACTIVE_WINDOW. Two X11 windows ("game", "steam", overlapping)
and a Wayland window ("browser"), across clicks, activation through
wlr-foreign-toplevel (the dock, Alt+Tab), a fullscreen game and workspaces.
Prints "ok: …" / "FAIL: …"; exits 1 on a failure.
    check.py <dnd-switch-client> <wine-window> <x11-probe> <directory for logs>"""
import subprocess
import sys
import time

CLIENT, WINE, PROBE, LOGS = sys.argv[1:5]
LEFT = 0x110
failures = 0
steps = open(f"{LOGS}/steps.log", "w")


def step(text):
    """What the checks do when (CLOCK_MONOTONIC ms), for the logs of a failure"""
    steps.write(f"{int(time.monotonic() * 1000)} {text}\n")
    steps.flush()


def check(condition, text, detail=""):
    global failures
    step(("ok: " if condition else "FAIL: ") + text)
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition else f" ({detail})"), flush=True)
    failures += not condition


def until(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.03)
    return bool(condition())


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

    def mark(self):
        return len(self.lines())

    def since(self, mark):
        return [line for line in self.lines()[mark:] if line != "ok"]

    def do(self, command, seconds=5):
        step(f"{self.name}: {command}")
        count = self.lines().count("ok")
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        if not until(lambda: self.lines().count("ok") > count, seconds):
            raise SystemExit(f"{self.name}: no answer to {command}")

    def wait(self, line, mark, seconds=3.0):
        return until(lambda: line in self.since(mark), seconds)

    def end(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            try:
                self.process.wait(5)
            except subprocess.TimeoutExpired:
                self.process.kill()


pointer = Client("input", CLIENT, "input", "1280", "720")
browser = Client("browser", CLIENT, "window", "browser", "48", "float")
time.sleep(0.3)
game = Client("game", WINE, "game")
time.sleep(0.3)
steam = Client("steam", WINE, "steam")
probe = Client("probe", PROBE)


def query(why):
    mark = probe.mark()
    probe.do("query")
    seen = dict(line.split(" ", 1) for line in probe.since(mark) if " " in line)
    step(f"{why}: {seen}")
    return seen


def click(x, y):
    pointer.do(f"move {x} {y}")
    time.sleep(0.05)
    pointer.do(f"down {LEFT}")
    pointer.do(f"up {LEFT}")
    time.sleep(0.4)


def key(code):
    pointer.do(f"press {code}")
    time.sleep(0.05)
    pointer.do(f"release {code}")
    time.sleep(0.4)


def activate(app_id):
    """As the dock and Alt+Tab do: wlr-foreign-toplevel activate"""
    switcher = Client("switcher", CLIENT, "overlay")
    switcher.do("close")
    switcher.do(f"activate {app_id}")
    switcher.end()
    time.sleep(0.4)


def expect(why, under=None, focus=None, top=None):
    """After WHY: the window under the X pointer, the one with the X focus
    (_NET_ACTIVE_WINDOW the same) and the topmost in the X stacking order"""
    seen = query(why)
    stack = seen.get("stack", "").split()
    if under:
        check(seen.get("under") == under, f"{why}: the X window under the pointer is the {under}", seen)
    if focus:
        check(seen.get("focus") == focus, f"{why}: the X focus is on the {focus}", seen)
        check(seen.get("active") == focus, f"{why}: _NET_ACTIVE_WINDOW is the {focus}", seen)
    if top:
        check(stack[-1:] == [top], f"{why}: the {top} is on top in the X stacking order", seen)


F9, F10, F11, F12 = 67, 68, 87, 88
# Window rules put the game (640x480) at 0,0, steam (640x480) at 300,200 and
# the browser (400x300) at 960,420. Keys: F9/F10 workspace 1/2, F11 sends the
# window to workspace 2, F12 toggles fullscreen.
OVERLAP, STEAM_ONLY, BROWSER_XY = (500, 400), (900, 650), (1100, 500)

try:
    time.sleep(0.5)
    expect("steam mapped last", focus="steam", top="steam")
    click(100, 100)
    expect("click on the game", under="game", focus="game", top="game")
    pointer.do("move %d %d" % OVERLAP)
    time.sleep(0.3)
    expect("pointer where the game covers steam", under="game")
    click(*STEAM_ONLY)
    expect("click on steam", under="steam", focus="steam", top="steam")
    activate("game")
    expect("the dock activates the game", focus="game", top="game")
    pointer.do("move %d %d" % OVERLAP)
    time.sleep(0.3)
    expect("then the pointer where the game covers steam", under="game")
    click(*BROWSER_XY)
    expect("click on the Wayland browser", focus="none")
    activate("game")
    expect("the dock activates the game again", focus="game", top="game")

    click(100, 100)
    key(F12)
    click(700, 500)
    expect("fullscreen game", under="game", focus="game", top="game")
    activate("steam")
    expect("the dock activates steam over the fullscreen game", under="steam", focus="steam", top="steam")
    key(F11)
    expect("steam sent to workspace 2", under="game", focus="game", top="game")
    key(F10)
    expect("on workspace 2", focus="steam", top="steam")
    click(*STEAM_ONLY)
    expect("click on steam on workspace 2", under="steam", focus="steam", top="steam")
    key(F9)
    # Only the fullscreen game covers STEAM_ONLY on workspace 1
    expect("back on workspace 1", under="game", focus="game", top="game")
finally:
    for client in (probe, steam, game, browser, pointer):
        client.end()
sys.exit(1 if failures else 0)
