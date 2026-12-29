#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/snap-zones/run.sh, run as the session command of a private
headless tessel-wc with one 1280x720 output. Prints "ok: …" / "FAIL: …"; exits
1 on a failure.
    check.py <windows-client> <tessel-wc> <rc.xml> <directory of WLR_HEADLESS_DUMP> [<ignored>]"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

CLIENT, WC, RC = sys.argv[1:4]
LEFT = 0x110
WIDTH, HEIGHT = 1280, 720
TITLE = 26  # the built-in title bar height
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


# The layout Settings writes for the reporter's KDE layout: columns of 25, 50
# and 25 %, the side ones split in two (snap_layouts::zones, region names by
# the areas' paths).
def regions(columns=(25, 50, 25)):
    left, middle, right = columns
    areas = [("1-1", 0, 0, left, 50), ("1-2", 0, 50, left, 50), ("2", left, 0, middle, 100),
             ("3-1", left + middle, 0, right, 50), ("3-2", left + middle, 50, right, 50)]
    return "\n".join(f'    <region name="tessel-{name}" output="HEADLESS-1" x="{x}%" y="{y}%" width="{w}%" height="{h}%"/>'
                     for name, x, y, w, h in areas)


def configure(gap, columns=(25, 50, 25)):
    """A new rc.xml, read again."""
    with open(RC, "w") as file:
        file.write(f"""<?xml version="1.0"?>
<labwc_config>
  <core><gap>{gap}</gap></core>
  <windowRules>
    <windowRule identifier="*" serverDecoration="yes"/>
    <windowRule identifier="a"><action name="MoveTo" x="420" y="200"/></windowRule>
  </windowRules>
  <!-- tessel snap layouts begin -->
  <regions>
{regions(columns)}
  </regions>
  <!-- tessel snap layouts end -->
</labwc_config>
""")
    subprocess.run([WC, "--reconfigure"], check=True)
    time.sleep(0.4)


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


pointer = Client(CLIENT, "pointer", str(WIDTH), str(HEIGHT))


def place():
    found = windows()["a"]
    return tuple(found["current"][key] for key in ("x", "y", "width", "height")), found["maximized"]


def drag(x, y):
    """The window's title bar dragged to (x, y)."""
    time.sleep(0.6)  # not a double click with the drag before
    (left, top, width, _), _ = place()
    pointer.ask(f"move {left + 150} {top - 13}")
    pointer.ask(f"down {LEFT}")
    for step in range(1, 11):
        pointer.ask(f"move {640 + (x - 640) * step // 10} {360 + (y - 360) * step // 10}")
    time.sleep(0.1)
    pointer.ask(f"up {LEFT}")
    time.sleep(0.25)
    return place()


def area(x, y, w, h, gap):
    """Where tessel-wc puts a window in this area (view_get_region_snap_box):
    a full gap at the screen's edges, half of one at a border with another area."""
    x0, y0 = WIDTH * x // 100, HEIGHT * y // 100
    x1, y1 = WIDTH * (x + w) // 100, HEIGHT * (y + h) // 100
    half = gap / 2
    left = gap if x0 == 0 else half
    top = gap if y0 == 0 else half
    right = gap if x1 == WIDTH else half
    bottom = gap if y1 == HEIGHT else half
    return int(x0 + left), int(y0 + top), int(x1 - x0 - left - right), int(y1 - y0 - top - bottom)


def near(found, expected):
    """Within the borders and the title bar."""
    (fx, fy, fw, fh), (ex, ey, ew, eh) = found, expected
    return abs(fx - ex) <= 2 and abs(fy - TITLE - ey) <= 2 and abs(fw - ew) <= 3 and abs(fh + TITLE - eh) <= 3


def zones(gap):
    configure(gap)
    a = Client(CLIENT, "window", "a", "96")
    until(lambda: "a" in windows())
    time.sleep(0.2)
    for where, (x, y), (ax, ay, aw, ah) in (
            ("left edge, upper half: upper left area", (1, 180), (0, 0, 25, 50)),
            ("left edge, lower half: lower left area", (1, 540), (0, 50, 25, 50)),
            ("top edge in the middle: the wide centre, not maximized", (640, 1), (25, 0, 50, 100)),
            ("right edge, lower half: lower right area", (1278, 540), (75, 50, 25, 50)),
            ("bottom edge on the right: lower right area", (1100, 718), (75, 50, 25, 50)),
            ("right edge, upper half: upper right area", (1278, 180), (75, 0, 25, 50))):
        found, maximized = drag(x, y)
        expected = area(ax, ay, aw, ah, gap)
        check(near(found, expected) and not maximized, f"gap {gap}: {where}", (found, expected, maximized))
    # Into the centre, then the borders move (the editor's drag): the window follows its area.
    found, _ = drag(640, 1)
    configure(gap, (30, 40, 30))
    found, maximized = place()
    expected = area(30, 0, 40, 100, gap)
    check(near(found, expected) and not maximized, f"gap {gap}: a snapped window follows its area when the borders move",
          (found, expected))
    a.end()
    until(lambda: "a" not in windows())


zones(12)
zones(0)
pointer.end()
sys.exit(failures > 0)
