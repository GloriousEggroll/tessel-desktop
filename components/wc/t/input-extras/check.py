#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/input-extras/run.sh, run as the session command of a private
headless tessel-wc with three outputs (HEADLESS-1..3) and run.sh's rc.xml:

  check.py <input-extras-client> <tessel-wc> <test directory>

- #115: MoveToOutput direction="next"/"previous" (F9/F10) cycles a window
  through the outputs by connector name, wrapping around, also when the
  outputs are arranged in another order (with wlr-randr).
- #115: the suite's Super+Shift+Left/Right (MoveToOutput previous/next)
  move the window; with a window tiling block after the suite block (its
  swap keys, here commands that leave a file) the tiling bindings run
  instead and the window stays; without the block again, they move it.
- #117: <mouse><buttonMap>, mouse bindings of buttons by event code
  ("0x118") and the SendKeys action (to the focused window, or a compositor
  key binding of those keys).
- #114: <findPointer ctrl="yes" shake="yes">: Ctrl alone shows rings (drawn,
  WLR_HEADLESS_DUMP), Ctrl in a chord, held or with a click does not; Ctrl
  still reaches the window; shaking the pointer shows it bigger for a moment;
  both off after a reconfigure without the element.
Prints "ok: …" / "FAIL: …"; exits 1 on a failure."""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time

CLIENT, WC, D = sys.argv[1], sys.argv[2], sys.argv[3]
RUNTIME, DISPLAY = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
SOCKET = os.path.join(RUNTIME, f"tessel-tiling-{DISPLAY}.sock")
WIN_LOG = os.path.join(D, "win.log")
WC_LOG = os.path.join(D, "wc.log")
SHADE = 0x60
failures = 0
children = []


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition or not detail else f" ({detail})"), flush=True)
    failures += not condition
    return condition


def request(command):
    reply_dir = tempfile.mkdtemp(prefix="ie-", dir=RUNTIME)
    path = os.path.join(reply_dir, "r")
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
        s.bind(path)
        s.settimeout(2)
        s.sendto(command.encode(), SOCKET)
        data = s.recv(65536)
    os.unlink(path)
    os.rmdir(reply_dir)
    return json.loads(data)


def window(app_id):
    found = [w for w in request("windows")["windows"] if w["app_id"] == app_id]
    return found[0] if found else None


def wait(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


class Input:
    def __init__(self, width, height):
        self.child = subprocess.Popen([CLIENT, "input", str(width), str(height)], stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, text=True)
        children.append(self.child)
        if self.child.stdout.readline().strip() != "ready":
            raise SystemExit("FAIL: the input client did not start")

    def __call__(self, *commands):
        for command in commands:
            self.child.stdin.write(command + "\n")
            self.child.stdin.flush()
            if self.child.stdout.readline().strip() != "ok":
                raise SystemExit(f"FAIL: input command {command!r}")

    def click(self, code):
        self(f"down {code}", f"up {code}")

    def tap(self, code):
        self(f"press {code}", f"release {code}")


def mark(text):
    """A step in the window's log; returns what follows it."""
    with open(WIN_LOG, "a") as log:
        log.write(f"== {text}\n")
    return text


def since(step, prefix=("key ", "button ", "mods ")):
    lines, seen = [], False
    with open(WIN_LOG) as log:
        for line in log:
            line = line.strip()
            if line == f"== {step}":
                seen, lines = True, []
            elif seen and line.startswith(prefix):
                lines.append(line)
    return lines


def log_count(text):
    with open(WC_LOG, errors="replace") as log:
        return log.read().count(text)


def ppm(name):
    """(width, height, rgb bytes) of what output `name` shows."""
    path = os.path.join(D, "dump", f"{name}.ppm")
    for _ in range(20):
        try:
            with open(path, "rb") as f:
                data = f.read()
            parts = data.split(b"\n", 3)
            if parts[0] == b"P6":
                w, h = map(int, parts[1].split())
                pixels = parts[3]
                if len(pixels) >= w * h * 3:
                    return w, h, pixels
        except (OSError, ValueError, IndexError):
            pass
        time.sleep(0.02)
    return None


def pixel(image, x, y):
    w, h, data = image
    i = (y * w + x) * 3
    return tuple(data[i:i + 3])


def keep(name, as_name):
    """With IE_KEEP=<directory>, a copy of what output `name` shows now."""
    directory = os.environ.get("IE_KEEP")
    if directory:
        shutil.copy(os.path.join(D, "dump", f"{name}.ppm"), os.path.join(directory, f"{as_name}.ppm"))


def bright_left_of(name, x, y):
    """Bright pixels on the row of the pointer, left of it (the rings cross it
    there; the pointer's own image is right of and below its hot spot)."""
    image = ppm(name)
    if not image:
        return -1
    return sum(1 for px in range(max(0, x - 70), x - 4) if min(pixel(image, px, y)) > 0xd0)


def changed_near(name, x, y, size=90):
    """Pixels of the box below and right of the pointer that are not the window."""
    image = ppm(name)
    if not image:
        return -1
    w, h, _ = image
    return sum(1 for py in range(y, min(h, y + size)) for px in range(x, min(w, x + size))
               if pixel(image, px, py) != (SHADE, SHADE, SHADE))


def main():
    with open(WIN_LOG, "w"):
        pass
    # A pointer and a keyboard first: the window asks for them
    first = Input(1, 1)
    win_out = open(WIN_LOG, "a")
    win = subprocess.Popen([CLIENT, "window", "ie-win", str(SHADE)], stdin=subprocess.PIPE, stdout=win_out, text=True)
    children.append(win)
    w = wait(lambda: window("ie-win"))
    if not check(w is not None, "the window is listed", json.dumps(request("windows"))[:600]):
        return
    # Where each output is: send the window there and read its usable area.
    areas = {}
    for name in ("HEADLESS-1", "HEADLESS-2", "HEADLESS-3"):
        request(f"send-window-output {window('ie-win')['id']} {name}")
        v = wait(lambda: (lambda v: v if v and v["output_name"] == name else None)(window("ie-win")))
        if check(v is not None, f"the window goes to {name}"):
            areas[name] = v["workarea"]
    if len(areas) != 3:
        return
    right = max(a["x"] + a["width"] for a in areas.values())
    bottom = max(a["y"] + a["height"] for a in areas.values())
    inp = Input(right, bottom)
    first.child.kill()

    # ---- #115: the next and previous output by connector name, wrapping.
    def on(name):
        return wait(lambda: (lambda v: v if v and v["output_name"] == name and v["maximized"] else None)(window("ie-win")))

    request(f"send-window-output {window('ie-win')['id']} HEADLESS-1")
    on("HEADLESS-1")
    for key, expected in ((67, "HEADLESS-2"), (67, "HEADLESS-3"), (67, "HEADLESS-1"), (68, "HEADLESS-3"), (68, "HEADLESS-2"),
                          (68, "HEADLESS-1")):
        inp.tap(key)
        check(on(expected) is not None, f"{'F9 (next)' if key == 67 else 'F10 (previous)'} moves the window to {expected}",
              json.dumps(window("ie-win")))
    wlr_randr = shutil.which("wlr-randr")
    if wlr_randr:
        # HEADLESS-3 leftmost, HEADLESS-1 in the middle: the order stays by name.
        width = areas["HEADLESS-1"]["width"]
        subprocess.run([wlr_randr, "--output", "HEADLESS-3", "--pos", "0,0", "--output", "HEADLESS-1", "--pos", f"{width},0",
                        "--output", "HEADLESS-2", "--pos", f"{2 * width},0"], timeout=10, check=False)
        time.sleep(0.5)
        for key, expected in ((67, "HEADLESS-2"), (67, "HEADLESS-3"), (67, "HEADLESS-1")):
            inp.tap(key)
            check(on(expected) is not None, f"rearranged: F9 moves the window to {expected}", json.dumps(window("ie-win")))
        subprocess.run([wlr_randr, "--output", "HEADLESS-1", "--pos", "0,0", "--output", "HEADLESS-2", "--pos", f"{width},0",
                        "--output", "HEADLESS-3", "--pos", f"{2 * width},0"], timeout=10, check=False)
        time.sleep(0.5)
    else:
        print("skipped: no wlr-randr, the order is not checked with the outputs rearranged")
    # The suite's Super+Shift+Left/Right, then under a tiling block (later in rc.xml: it wins), then without it.
    def chord(code):
        inp("press 125", "press 42", "mods 65", f"press {code}", f"release {code}", "release 42", "release 125", "mods 0")

    request(f"send-window-output {window('ie-win')['id']} HEADLESS-1")
    on("HEADLESS-1")
    chord(106)
    check(on("HEADLESS-2") is not None, "Super+Shift+Right (suite block) moves the window to the next output", json.dumps(window("ie-win")))
    chord(105)
    check(on("HEADLESS-1") is not None, "Super+Shift+Left (suite block) moves it back", json.dumps(window("ie-win")))
    rc = os.path.join(D, "cfg", "rc.xml")
    with open(rc) as f:
        suite_only = f.read()
    tiling = ('    <!-- Tessel Tiling keyboard begin -->\n'
              f'    <keybind key="W-S-Left"><action name="Execute" command="touch {D}/swap-l"/></keybind>\n'
              f'    <keybind key="W-S-Right"><action name="Execute" command="touch {D}/swap-r"/></keybind>\n'
              '    <!-- Tessel Tiling keyboard end -->\n  </keyboard>')
    with open(rc, "w") as f:
        f.write(suite_only.replace("  </keyboard>", tiling, 1))
    subprocess.run([WC, "--reconfigure"], timeout=10, check=False)
    time.sleep(0.8)
    chord(106)
    check(wait(lambda: os.path.exists(os.path.join(D, "swap-r"))), "with the tiling block, Super+Shift+Right runs tiling's binding")
    time.sleep(0.3)
    check(window("ie-win")["output_name"] == "HEADLESS-1", "and the window stays on its output", json.dumps(window("ie-win")))
    chord(105)
    check(wait(lambda: os.path.exists(os.path.join(D, "swap-l"))), "with the tiling block, Super+Shift+Left runs tiling's binding")
    with open(rc, "w") as f:
        f.write(suite_only)
    subprocess.run([WC, "--reconfigure"], timeout=10, check=False)
    time.sleep(0.8)
    os.unlink(os.path.join(D, "swap-r"))
    chord(106)
    check(on("HEADLESS-2") is not None, "tiling block gone: Super+Shift+Right moves the window to the next output again",
          json.dumps(window("ie-win")))
    check(not os.path.exists(os.path.join(D, "swap-r")), "and tiling's binding no longer runs")

    request(f"send-window-output {window('ie-win')['id']} HEADLESS-1")
    w = on("HEADLESS-1")
    area = w["workarea"]
    cx, cy = area["x"] + area["width"] // 2, area["y"] + area["height"] // 2
    inp(f"move {cx} {cy}")
    time.sleep(0.2)

    # ---- #117: mouse buttons.
    step = mark("side")
    inp.click(275)
    got = wait(lambda: since(step) if len(since(step)) >= 4 else None) or since(step)
    check(got == ["mods 4", "key 46 1", "key 46 0", "mods 0"], "Side (SendKeys C-c): the window gets Ctrl+C, not the button", got)
    step = mark("task")
    inp.click(279)
    got = wait(lambda: since(step) if len(since(step)) >= 2 else None) or since(step)
    check(got == ["button 274 1", "button 274 0"], "Task (buttonMap to Middle): the window gets a middle click", got)
    step = mark("button9")
    inp.click(280)
    check(wait(lambda: os.path.exists(os.path.join(D, "button9"))), "button 0x118: its mouse binding runs")
    step2 = mark("extra")
    inp.click(276)
    check(wait(lambda: os.path.exists(os.path.join(D, "f8"))), "Extra (SendKeys F8): the compositor's F8 binding runs")
    time.sleep(0.2)
    check(since(step) == [], "bound buttons and the keys of a compositor binding do not reach the window", since(step))
    step = mark("forward")
    inp.click(277)
    got = wait(lambda: since(step) if len(since(step)) >= 2 else None) or since(step)
    check(got == ["button 277 1", "button 277 0"], "an unbound button (Forward) reaches the window", got)

    # ---- #114: Ctrl alone shows rings around the pointer.
    lx, ly = cx - area["x"], cy - area["y"]
    rings = log_count("find-pointer: rings")
    step = mark("ctrl")
    inp.tap(29)
    time.sleep(0.12)
    drawn = bright_left_of("HEADLESS-1", lx, ly)
    keep("HEADLESS-1", "rings")
    check(log_count("find-pointer: rings") == rings + 1, "Ctrl pressed and released alone shows the rings")
    check(drawn > 0, "the rings are drawn around the pointer", f"{drawn} bright pixels")
    got = since(step, ("key ",))
    check(got == ["key 29 1", "key 29 0"], "the window still gets Ctrl", got)
    time.sleep(1.0)
    check(bright_left_of("HEADLESS-1", lx, ly) == 0, "the rings are gone after a moment")
    for text, commands in (("in a chord (Ctrl+C)", ["press 29", "press 46", "release 46", "release 29"]),
                           ("with a click", ["press 29", "down 272", "up 272", "release 29"]),
                           ("after another key", ["press 42", "press 29", "release 29", "release 42"])):
        inp(*commands)
        time.sleep(0.1)
        check(log_count("find-pointer: rings") == rings + 1, f"Ctrl {text} shows nothing")
    inp("press 29")
    time.sleep(0.8)
    inp("release 29")
    time.sleep(0.1)
    check(log_count("find-pointer: rings") == rings + 1, "Ctrl held for a while shows nothing")
    inp.tap(97)
    time.sleep(0.1)
    check(log_count("find-pointer: rings") == rings + 2, "Right Ctrl alone shows the rings too")

    # ---- #114: shaking makes the pointer bigger.
    time.sleep(1.0)
    inp(f"move {cx} {cy}")
    time.sleep(0.2)
    small = changed_near("HEADLESS-1", lx, ly)
    bigger = log_count("find-pointer: bigger pointer")
    inp(f"move {cx - 300} {cy}")
    for x in range(cx - 300, cx + 1, 20):
        inp(f"move {x} {cy}")
        time.sleep(0.02)
    time.sleep(0.2)
    check(log_count("find-pointer: bigger pointer") == bigger, "a slow move in one direction is no shake")
    inp(f"shake {cx - 150} {cy} 150 12", f"move {cx} {cy}")
    check(wait(lambda: log_count("find-pointer: bigger pointer") == bigger + 1, 1.0), "shaking the pointer shows it bigger")
    time.sleep(0.25)
    big = changed_near("HEADLESS-1", lx, ly)
    keep("HEADLESS-1", "bigger")
    print(f"info: {drawn} bright pixels of the rings; pointer pixels {small} before, {big} while shaken")
    # Over a window that sets no cursor of its own the pointer is not drawn
    # (small may be 0); the bigger one is drawn by the compositor.
    check(big > max(200, 3 * small), "the pointer is drawn bigger", f"{small} pixels before, {big} while shaken")
    time.sleep(1.5)
    after = changed_near("HEADLESS-1", lx, ly)
    check(0 <= after <= small + max(20, small // 2), "then it is its own size again", f"{after} pixels, {small} before")

    # ---- off: rc.xml without <findPointer>.
    rc = os.path.join(D, "cfg", "rc.xml")
    with open(rc) as f:
        text = f.read()
    with open(rc, "w") as f:
        f.write(text.replace('<findPointer ctrl="yes" shake="yes"/>', ""))
    subprocess.run([WC, "--reconfigure"], timeout=10, check=False)
    time.sleep(0.8)
    rings = log_count("find-pointer: rings")
    bigger = log_count("find-pointer: bigger pointer")
    inp.tap(29)
    inp(f"shake {cx - 150} {cy} 150 12", f"move {cx} {cy}")
    time.sleep(0.3)
    check(log_count("find-pointer: rings") == rings and log_count("find-pointer: bigger pointer") == bigger,
          "without <findPointer> neither Ctrl nor a shake shows anything")


try:
    main()
except Exception as error:  # noqa: BLE001 - reported as a failure
    check(False, f"exception {error!r}")
finally:
    for child in children:
        child.kill()
sys.exit(1 if failures else 0)
