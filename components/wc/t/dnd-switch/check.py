#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/dnd-switch/run.sh (issue #67), run as the session command
of a private headless tessel-wc with one 1280x720 output: while a button holds
a drag and drop, Alt+Tab switches windows (the shell's switcher, a layer-shell
overlay that wants the keyboard, and labwc's own window cycling), and the drop
lands in the window that is under the pointer afterwards. Also a drag over a
panel of the top layer. Prints "ok: …" / "FAIL: …"; exits 1 on a failure.
    check.py <client> <directory for logs> <file the A-Tab keybind touches>"""
import os
import subprocess
import sys
import time

CLIENT, LOGS, ALTTAB = sys.argv[1:4]
LEFT = 0x110
KEY_ESC, KEY_TAB, KEY_LEFTSHIFT, KEY_LEFTALT, KEY_LEFTMETA = 1, 15, 42, 56, 125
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


class Client:
    def __init__(self, name, *args):
        self.name = name
        self.path = f"{LOGS}/{name}.log"
        self.log = open(self.path, "w")
        self.process = subprocess.Popen([CLIENT, *args], stdin=subprocess.PIPE, stdout=self.log, text=True)
        if not until(lambda: "ready" in self.lines(), 5):
            raise SystemExit(f"{name} did not start: {self.lines()}")

    def lines(self):
        with open(self.path) as file:
            return file.read().splitlines()

    def mark(self):
        return len(self.lines())

    def since(self, mark):
        return [line for line in self.lines()[mark:] if line != "ok"]

    def do(self, command):
        count = self.lines().count("ok")
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        if not until(lambda: self.lines().count("ok") > count, 5):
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


# The input client first: the seat then has a pointer and a keyboard.
pointer = Client("input", "input", "1280", "720")


def move(x, y):
    pointer.do(f"move {x} {y}")
    time.sleep(0.05)


MODIFIERS = {KEY_LEFTSHIFT: 1, KEY_LEFTALT: 8, KEY_LEFTMETA: 64}  # Shift, Mod1, Mod4
held = set()


def keys(*steps):
    """+CODE presses, -CODE releases."""
    for step in steps:
        code = abs(step)
        pointer.do(("press " if step > 0 else "release ") + str(code))
        if code in MODIFIERS:
            (held.add if step > 0 else held.discard)(code)
            pointer.do(f"mods {sum(MODIFIERS[c] for c in held)}")
        time.sleep(0.1)


def begin_drag(source, x, y):
    move(x, y)
    pointer.do(f"down {LEFT}")
    time.sleep(0.1)
    mark = source.mark()
    source.do("drag")
    move(x + 15, y + 10)
    check(source.wait("dnd-enter", mark), f"the drag from {source.name} is over {source.name}", source.since(mark))


def drop(x, y):
    move(x, y)
    pointer.do(f"up {LEFT}")
    time.sleep(0.3)


def shell_switcher(source, target):
    """Alt+Tab runs a program that maps an overlay wanting the keyboard; it
    chooses the window when Alt goes up, as tessel-shell's switcher does,
    through wlr-foreign-toplevel activate (the dock's spring-loading too)."""
    if os.path.exists(ALTTAB):
        os.unlink(ALTTAB)
    begin_drag(source, 640, 300)
    keys(KEY_LEFTALT, KEY_TAB, -KEY_TAB)
    check(until(lambda: os.path.exists(ALTTAB)), "Alt+Tab during a drag runs its keybinding")
    switcher = Client("switcher", "overlay")
    check(switcher.wait("key-enter", 0), "the switcher gets the keyboard during the drag", switcher.since(0))
    mark = switcher.mark()
    keys(KEY_LEFTSHIFT)
    check(switcher.wait("mods 9", mark), "the switcher gets the modifiers (Alt+Shift)", switcher.since(mark))
    mark = switcher.mark()
    keys(-KEY_LEFTSHIFT, -KEY_LEFTALT)
    check(switcher.wait("mods 0", mark), "the switcher sees Alt go up", switcher.since(mark))
    target_mark, source_mark = target.mark(), source.mark()
    switcher.do("close")
    switcher.do(f"activate {target.name}")
    switcher.end()
    check(target.wait("key-enter", target_mark), f"{target.name} gets the keyboard", target.since(target_mark))
    check(target.wait("activated 1", target_mark), f"{target.name} is activated during the drag",
        target.since(target_mark))
    check(source.wait("activated 0", source_mark), f"{source.name} is no longer activated", source.since(source_mark))
    check(target.wait("dnd-enter", target_mark),
        f"the drag enters {target.name}, now under the pointer, without a motion", target.since(target_mark))
    drop(650, 320)
    check(target.wait("dropped payload-67", target_mark), f"the drop lands in {target.name}", target.since(target_mark))
    check(source.wait("source-finished", source_mark), f"{source.name} learns that its drag finished",
        source.since(source_mark))
    check("source-cancelled" not in source.since(source_mark), "the drag was not cancelled", source.since(source_mark))


def labwc_cycle(source, target):
    """Super+Tab is NextWindow: labwc's own window cycling."""
    begin_drag(source, 640, 300)
    target_mark, source_mark = target.mark(), source.mark()
    keys(KEY_LEFTMETA, KEY_TAB, -KEY_TAB, -KEY_LEFTMETA)
    check(target.wait("key-enter", target_mark), f"window cycling focuses {target.name}", target.since(target_mark))
    check(target.wait("activated 1", target_mark), f"and activates it", target.since(target_mark))
    check(target.wait("dnd-enter", target_mark), f"the drag enters {target.name} after window cycling",
        target.since(target_mark))
    drop(650, 320)
    check(target.wait("dropped payload-67", target_mark), f"the drop lands in {target.name}", target.since(target_mark))
    check(source.wait("source-finished", source_mark), f"{source.name} learns that its drag finished",
        source.since(source_mark))


def keys_during_drag(source):
    """Keys reach the focused window during a drag (Chromium's drag source
    cancels on Escape); the drag goes on."""
    begin_drag(source, 640, 300)
    mark = source.mark()
    keys(KEY_ESC, -KEY_ESC)
    check(source.wait(f"key {KEY_ESC} 1", mark), "the focused drag source gets keys during its drag",
        source.since(mark))
    drop(650, 320)
    check(source.wait("dropped payload-67", mark), "the drag goes on after the key", source.since(mark))


def panel_drop(source):
    """A panel of the top layer (the dock) takes drops."""
    panel = Client("panel", "panel")
    time.sleep(0.3)
    begin_drag(source, 640, 300)
    mark, panel_mark = source.mark(), panel.mark()
    move(640, 700)
    check(panel.wait("dnd-enter", panel_mark), "the drag enters the panel", panel.since(panel_mark))
    check(source.wait("dnd-leave", mark), "and leaves the window", source.since(mark))
    drop(645, 702)
    check(panel.wait("dropped payload-67", panel_mark), "the drop lands in the panel", panel.since(panel_mark))
    panel.end()


a = Client("a", "window", "a", "48")
time.sleep(0.3)
b = Client("b", "window", "b", "208")
time.sleep(0.3)
try:
    shell_switcher(b, a)        # b on top: drag from b, switch to a
    time.sleep(0.3)
    labwc_cycle(a, b)           # a on top now: drag from a, cycle to b
    time.sleep(0.3)
    keys_during_drag(b)
    time.sleep(0.3)
    panel_drop(b)
finally:
    for client in (a, b, pointer):
        client.end()
sys.exit(1 if failures else 0)
