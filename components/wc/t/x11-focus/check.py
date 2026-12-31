#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/x11-focus/run.sh (issues #107 and #122), run as the session
command of a private headless tessel-wc with one 1280x720 output and Xwayland:
the keyboard follows the focus between a Wayland window ("browser") and an X11
window that takes the focus as Wine does ("game", globally active input:
WM_TAKE_FOCUS answered with XSetInputFocus, sometimes late), across clicks and
the shell's Alt+Tab switcher. Prints "ok: …" / "FAIL: …"; exits 1 on a failure.
    check.py <dnd-switch-client> <wine-window> <directory for logs>"""
import subprocess
import sys
import time

CLIENT, WINE, LOGS = sys.argv[1:4]
LEFT = 0x110
KEY_A, KEY_TAB, KEY_LEFTALT = 30, 15, 56
X_KEY_A = KEY_A + 8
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
# Window rules put the game (640x480) at 0,0 and the browser (400x300) at 800,400
GAME_XY, BROWSER_XY = (300, 200), (1000, 550)


def key(code):
    pointer.do(f"press {code}")
    time.sleep(0.05)
    pointer.do(f"release {code}")


def click(x, y, seconds=5):
    pointer.do(f"move {x} {y}", seconds)
    time.sleep(0.05)
    pointer.do(f"down {LEFT}")
    pointer.do(f"up {LEFT}")


def answers_done():
    """Every WM_TAKE_FOCUS since the last check was answered. A loaded
    machine (a package build) can delay a game's answer that is due at once
    by a second: until it comes, the keyboard rightly stays where it was."""
    lines = game.since(answers_done.mark)
    return "take-focus" not in lines or "answered" in lines[len(lines) - lines[::-1].index("take-focus"):]


answers_done.mark = 0


def game_has_x_focus():
    events = [line for line in game.since(0) if line in ("focus-in", "focus-out")]
    return bool(events) and events[-1] == "focus-in"


def typed_into(text, why):
    """An A typed now reaches that window (only)"""
    if not until(answers_done, 10):
        check(False, f"{why}: the game answers WM_TAKE_FOCUS", game.since(answers_done.mark))
    time.sleep(0.2)
    b, g = browser.mark(), game.mark()
    key(KEY_A)
    to_browser = until(lambda: f"key {KEY_A} 1" in browser.since(b), 1.0)
    to_game = until(lambda: f"key {X_KEY_A}" in game.since(g), 0.5)
    where = ("browser" if to_browser else "") + ("game" if to_game else "")
    answers_done.mark = game.mark()
    check(where == text, f"{why}: a key goes to the {text}", f"it went to: {where or 'nobody'}")


def switcher_open():
    """Alt+Tab: tessel-shell maps an overlay that wants the keyboard"""
    pointer.do(f"press {KEY_LEFTALT}")
    pointer.do("mods 8")
    switcher = Client("switcher", CLIENT, "overlay")
    if not switcher.wait("key-enter", 0):
        check(False, "the switcher gets the keyboard", switcher.since(0))
    return switcher


def switcher_choose(switcher, app_id):
    """Alt goes up: the switcher unmaps, then activates the window it shows
    (wlr-foreign-toplevel), as tessel-shell's does"""
    pointer.do(f"release {KEY_LEFTALT}")
    pointer.do("mods 0")
    switcher.do("close")
    switcher.do(f"activate {app_id}")
    switcher.end()


try:
    check(game.wait("focus-in", 0, 5), "the new game window takes the focus", game.since(0))
    typed_into("game", "new window")

    # Plain clicks and Alt+Tab, the game answering at once
    click(*BROWSER_XY)
    time.sleep(0.3)
    typed_into("browser", "click on the browser")
    click(*GAME_XY)
    time.sleep(0.3)
    typed_into("game", "click on the game")
    switcher_choose(switcher_open(), "browser")
    time.sleep(0.3)
    typed_into("browser", "Alt+Tab to the browser")
    switcher_choose(switcher_open(), "game")
    time.sleep(0.3)
    typed_into("game", "Alt+Tab to the game")

    # A busy game answers WM_TAKE_FOCUS late. Alt+Tab from the game to the
    # browser: closing the switcher first offered the focus to the game (the
    # topmost window), and the late answer took the keyboard back.
    game.do("delay 500")
    switcher_choose(switcher_open(), "browser")
    time.sleep(1.0)
    typed_into("browser", "late answer, Alt+Tab to the browser")

    # The browser has the keyboard. A click on the game offers it the focus;
    # Alt+Tab opens before the late answer. The game kept the X focus then,
    # but not the keyboard, and later clicks on it sent no X focus event.
    game.do("delay 0")
    click(*BROWSER_XY)
    time.sleep(0.3)
    typed_into("browser", "click on the browser")
    game.do("delay 500")
    click(*GAME_XY)
    time.sleep(0.1)
    switcher = switcher_open()
    time.sleep(0.8)
    switcher_choose(switcher, "browser")
    time.sleep(1.0)
    typed_into("browser", "late answer during Alt+Tab, then the browser")
    game.do("delay 0")
    click(*GAME_XY)
    time.sleep(0.5)
    typed_into("game", "click on the game afterwards")
    switcher_choose(switcher_open(), "browser")
    time.sleep(0.5)
    typed_into("browser", "Alt+Tab to the browser afterwards")
    switcher_choose(switcher_open(), "game")
    time.sleep(0.5)
    typed_into("game", "Alt+Tab to the game afterwards")

    # The game asks for the focus (_NET_ACTIVE_WINDOW) while Alt+Tab is
    # open and takes the X focus, but the switcher keeps the keyboard. The
    # switcher closes and offers the game the focus: its answer changes
    # nothing, so no X focus event came.
    click(*BROWSER_XY)
    time.sleep(0.3)
    typed_into("browser", "click on the browser")
    switcher = switcher_open()
    mark = game.mark()
    game.do("activate")
    # The click on the browser took the X focus from the game: it gets a
    # focus-in for its answer, and keeps the X focus. (On slow builders the
    # fake game once read that focus-in into Xlib's queue in XFlush() and
    # then slept in poll(): see wine-window.c.)
    check(until(lambda: "focus-in" in game.since(mark) and game_has_x_focus(), 5),
          "the game takes the X focus during Alt+Tab",
          [line for line in game.since(0) if line in ("take-focus", "answered", "focus-in", "focus-out")][-12:])
    switcher_choose(switcher, "browser")
    time.sleep(0.5)
    typed_into("browser", "the game asked for the focus during Alt+Tab, then the browser")
    click(*GAME_XY)
    time.sleep(0.5)
    typed_into("game", "click on the game afterwards")

    # After 32768 requests of the window manager's X connection (each
    # property change of a window costs one) a 16-bit comparison of
    # sequence numbers took every X focus event of a client for stale.
    click(*BROWSER_XY)
    time.sleep(0.3)
    typed_into("browser", "click on the browser")
    game.do("spam 34000", 120)
    time.sleep(0.5)
    # The window manager still reads the 34000 changes back, one round trip
    # each, before it handles the pointer: seconds on a busy single CPU
    click(*GAME_XY, 120)
    time.sleep(0.5)
    typed_into("game", "34000 requests later, click on the game")
    switcher_choose(switcher_open(), "browser")
    time.sleep(0.5)
    typed_into("browser", "Alt+Tab to the browser")
    switcher_choose(switcher_open(), "game")
    time.sleep(0.5)
    typed_into("game", "34000 requests later, Alt+Tab to the game")
finally:
    for client in (game, browser, pointer):
        client.end()
sys.exit(1 if failures else 0)
