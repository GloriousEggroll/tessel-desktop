#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/windows/run.sh, run as the session command of a private
headless tessel-wc with one 1280x720 output. Prints "ok: …" / "FAIL: …"; exits
1 on a failure.
    check.py <client> <tessel-wc> <rc.xml> <directory of WLR_HEADLESS_DUMP> [<x11-window>]"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

CLIENT, WC, RC, SHOWN, X11 = sys.argv[1:6]
LEFT, RIGHT, MIDDLE, SIDE = 0x110, 0x111, 0x112, 0x113
RECENT = 5.3  # seconds after which input no longer counts (focus-stealing.c)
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


def windows():
    """The windows by app id, as the control socket has them."""
    runtime = os.environ["XDG_RUNTIME_DIR"]
    with tempfile.TemporaryDirectory(dir=runtime, prefix="q-") as directory, \
            socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sock:
        sock.bind(directory + "/r")
        sock.settimeout(5)
        sock.sendto(b"windows", f"{runtime}/tessel-tiling-{os.environ['WAYLAND_DISPLAY']}.sock")
        return {w["app_id"]: w for w in json.loads(sock.recv(65536))["windows"]}


def active():
    return next((name for name, w in windows().items() if w["active"]), None)


def configure(options):
    """A new rc.xml, read again."""
    with open(RC, "w") as file:
        file.write(f"""<?xml version="1.0"?>
<labwc_config>
  {options}
  <mouse><default/>
    <context name="Title">
      <mousebind button="Middle" action="Click"><action name="Close"/></mousebind>
      <mousebind button="Side" action="Click"><action name="ToggleAlwaysOnTop"/></mousebind>
    </context>
  </mouse>
  <theme><titlebar><layout>icon:desk,above,iconify,max,close</layout></titlebar></theme>
  <windowRules>
    <windowRule identifier="*" serverDecoration="yes"/>
    <windowRule identifier="a"><action name="MoveTo" x="60" y="80"/></windowRule>
    <windowRule identifier="b"><action name="MoveTo" x="360" y="120"/></windowRule>
    <windowRule identifier="b" title="97"><action name="MoveTo" x="800" y="380"/></windowRule>
    <windowRule identifier="x"><action name="MoveTo" x="900" y="80"/></windowRule>
  </windowRules>
</labwc_config>
""")
    subprocess.run([WC, "--reconfigure"], check=True)
    time.sleep(0.3)


class Client:
    def __init__(self, *command):
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.read()

    def read(self):
        return self.process.stdout.readline().strip()

    def ask(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()
        return self.read()

    def end(self):
        self.process.stdin.close()
        self.process.wait(5)


def window(app_id, shade=0x60):
    client = Client(CLIENT, "window", app_id, str(shade))
    until(lambda: app_id in windows())
    time.sleep(0.2)
    return client


pointer = Client(CLIENT, "pointer", "1280", "720")


def press(x, y, button=LEFT):
    pointer.ask(f"move {x} {y}")
    pointer.ask(f"down {button}")
    pointer.ask(f"up {button}")
    time.sleep(0.05)


def press_in(app_id):
    """A click near the lower left corner of a window, where no other one is."""
    box = windows()[app_id]["current"]
    x = box["x"] + (box["width"] - 12 if app_id == "b" else 12)
    press(x, box["y"] + box["height"] - 12)


def picture():
    """What the output shows, the pointer out of the way: pixel(x, y)."""
    pointer.ask("move 2 700")
    time.sleep(0.3)
    with open(f"{SHOWN}/HEADLESS-1.ppm", "rb") as file:
        assert file.readline() == b"P6\n"
        width, _height = map(int, file.readline().split())
        file.readline()
        data = file.read()
    return lambda x, y: data[(y * width + x) * 3:(y * width + x) * 3 + 3]


def title_bars():
    """Keep above, pin to all workspaces, middle click."""
    configure("")
    a, b = window("a", 0x30), window("b", 0xd0)
    box = windows()["b"]["current"]
    y = box["y"] - 13  # the built-in look: buttons of 26x26, no gaps

    def button(place):
        """The middle of the place-th button from the right."""
        return box["x"] + box["width"] - 13 - 26 * place

    def look(place):
        pixel = picture()
        return [pixel(button(place) + dx, y + dy) for dy in range(-12, 12) for dx in range(-12, 12)]

    for place, name in ((3, "keep above"), (4, "all workspaces")):
        press_in("b")
        off = look(place)
        check(len(set(off)) > 1, f"the {name} button is drawn")
        press(button(place), y)
        on = look(place)
        check(on != off, f"a click on the {name} button changes it")
        press_in("a")
        if place == 3:
            overlap = (box["x"] + 40, box["y"] + 40)
            check(picture()(*overlap) == b"\xd0\xd0\xd0", "the window stays above the focused one")
            press(box["x"] + 200, y, SIDE)  # what the window menu's "Always on Top" does
            press_in("b")
            check(look(place) == off, "turned off elsewhere, the button follows")
            press(box["x"] + 200, y, SIDE)
            check(look(place) == on, "and turned on")
            press(button(place), y)
            press_in("a")
            check(picture()(*overlap) == b"\x30\x30\x30", "off, the focused window is above it")
        else:
            press_in("b")
            press(button(place), y)
            check(look(place) == off, "and a second click changes it back")

    press(button(1), y, MIDDLE)
    check("b" in windows() and windows()["b"]["current"]["height"] > 500, "a middle click on a button is the button's own")
    press(button(1), 13, MIDDLE)
    time.sleep(0.2)
    place = windows()["b"]["current"]
    press(place["x"] + 200, place["y"] - 13, MIDDLE)
    check(until(lambda: "b" not in windows()), "a middle click on the title closes the window")
    check("a" in windows(), "and no other one")
    a.end()


def snapping():
    """Windows dragged to the edges of the screen, with the built-in defaults."""
    a = window("a")
    title = 26

    def drag(x, y):
        time.sleep(0.6)  # not a double click with the drag before
        box = windows()["a"]["current"]
        pointer.ask(f"move {box['x'] + 150} {box['y'] - 13}")
        pointer.ask(f"down {LEFT}")
        for step in range(1, 11):
            pointer.ask(f"move {640 + (x - 640) * step // 10} {360 + (y - 360) * step // 10}")
        time.sleep(0.1)
        pointer.ask(f"up {LEFT}")
        time.sleep(0.2)
        found = windows()["a"]
        return tuple(found["current"][key] for key in ("x", "y", "width", "height")), found["maximized"]

    half, rest = 640, 720
    for where, (x, y), (left, top, width, height) in (
            ("left edge: left half", (1, 360), (0, 0, half, rest)),
            ("right edge: right half", (1278, 360), (half, 0, half, rest)),
            ("top left corner: quarter", (1, 1), (0, 0, half, rest // 2)),
            ("top right corner: quarter", (1278, 1), (half, 0, half, rest // 2)),
            ("bottom left corner: quarter", (1, 718), (0, rest // 2, half, rest // 2)),
            ("bottom right corner: quarter", (1278, 718), (half, rest // 2, half, rest // 2))):
        (found_x, found_y, found_width, found_height), maximized = drag(x, y)
        # Within the borders and the title bar
        near = abs(found_x - left) <= 2 and abs(found_y - title - top) <= 2 \
            and abs(found_width - width) <= 3 and abs(found_height + title - height) <= 3
        check(near and not maximized, f"dragged to the {where}", (found_x, found_y, found_width, found_height, maximized))
    box, maximized = drag(640, 1)
    check(maximized, "dragged to the middle of the top edge: maximized", box)
    a.end()


def steal(client):
    """The window asks for the focus with a token of its own."""
    client.ask("activate " + client.ask("token"))
    time.sleep(0.1)


def focus():
    a, b = window("a"), window("b")
    press_in("a")
    press_in("b")
    check(active() == "b", "the clicked window has the focus", active())
    time.sleep(RECENT)
    steal(a)
    check(active() == "a", "by default a window gets the focus it asks for", active())

    configure("<focus><focusStealingPrevention>yes</focusStealingPrevention></focus>")
    press_in("b")
    steal(a)  # used a moment ago, but not within the last seconds
    check(active() == "b", "prevention: a window in the background does not get it", active())
    check(windows()["a"]["wants_attention"] and not windows()["b"]["wants_attention"], "it is marked")
    press_in("a")
    check(active() == "a" and not windows()["a"]["wants_attention"], "until it is focused")
    press_in("b")
    steal(a)
    check(active() == "a", "a window used within the last seconds gets it", active())

    time.sleep(RECENT)
    press_in("b")
    token = b.ask("token")
    time.sleep(RECENT)
    a.ask("activate " + token)
    time.sleep(0.1)
    check(active() == "a", "the program in use can pass the focus on, also to a slow one", active())

    press_in("b")
    time.sleep(RECENT)
    a.ask("activate " + b.ask("token"))
    time.sleep(0.1)
    check(active() == "b", "but not long after it was used", active())

    panel = Client(CLIENT, "panel")
    time.sleep(0.2)
    press(640, 700)
    a.ask("activate " + panel.ask("token"))
    time.sleep(0.1)
    check(active() == "a", "a panel can", active())
    press_in("b")
    time.sleep(RECENT)
    press(640, 700)
    steal(a)
    check(active() == "a", "and so can what it started without a token", active())
    press_in("b")
    time.sleep(RECENT)
    steal(b)
    c = Client(CLIENT, "window", "B", "97")
    time.sleep(0.3)
    check(active() == "B", "a new window is focused as before", active())
    press(820, 420)  # in "B", above the panel
    press_in("b")
    time.sleep(RECENT)
    steal(c)
    check(active() == "B", "a program moves the focus between its own windows", active())
    c.end()
    panel.end()

    if X11:
        x = Client(X11, "x")
        until(lambda: active() == "x")
        press_in("x")
        press_in("b")
        x.ask("")
        time.sleep(0.2)
        check(active() == "x", "X11: a window used within the last seconds gets the focus", active())
        press_in("b")
        time.sleep(RECENT)
        x.ask("")
        time.sleep(0.2)
        check(active() == "b" and windows()["x"]["wants_attention"], "X11: one in the background does not", active())
        configure("")
        x.ask("")
        time.sleep(0.2)
        check(active() == "x", "X11: by default it does", active())
        x.end()
    else:
        print("skipped: no Xwayland")
    a.end()
    b.end()


def menus():
    """An open menu when something that wants all keys appears."""
    a = window("a")
    press_in("a")
    a.ask("popup")
    time.sleep(0.1)
    check(a.ask("dismissed") == "no", "a menu opens")
    panel = Client(CLIENT, "panel")
    time.sleep(0.2)
    check(a.ask("dismissed") == "no", "a panel that appears leaves it open")
    overlay = Client(CLIENT, "overlay")
    time.sleep(0.2)
    check(a.ask("dismissed") == "yes", "an overlay that takes the keyboard closes it")
    press(900, 500)
    check(overlay.ask("presses") == "1", "and gets the first click")
    overlay.ask("popup")
    overlay.ask("exclusive")
    check(overlay.ask("dismissed") == "no", "the overlay's own menu stays open")
    press(900, 500)
    overlay.end()
    panel.end()
    a.end()


title_bars()
snapping()
menus()
focus()
pointer.end()
sys.exit(failures > 0)
