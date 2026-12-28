#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/resize-pacing/run.sh (issue #131), run as the session
command of a private headless tessel-wc with one 1280x720 output. A slow
Wayland client (client.c) and a slow X11 client (x11-client.c) are resized
interactively from their top and left edges, and every picture the output
shows meanwhile (WLR_HEADLESS_DUMP) is measured:
  - the opposite edge never moves,
  - the window shown always has a size its client committed (X11: was
    given), so the compositor never shows a new position with an old size,
  - Wayland: no configure is sent while the client has not acked the one
    before (the compositor waits for slow clients instead of piling up
    configures they answer late),
  - the window reaches the pointer's last position in bounded time.
At scale 1 and, with wlr-randr, at scale 1.125 (X11 windows get X11
coordinates of their own there). Prints "ok: …" / "FAIL: …"; exits 1 on a
failure.
    check.py <client> <tessel-wc> <directory of WLR_HEADLESS_DUMP> [<x11-client>]"""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time

CLIENT, WC, SHOWN, X11 = sys.argv[1:5]
DUMP = f"{SHOWN}/HEADLESS-1.ppm"
BAR_BOTTOM, BAR_RIGHT = b"\x20\xd0\x20", b"\xd0\x20\xd0"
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


class Process:
    """A client whose output lines are collected, with the time of each."""

    def __init__(self, *command):
        self.process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.lines = []
        self.event = threading.Condition()
        threading.Thread(target=self.reader, daemon=True).start()

    def reader(self):
        for line in self.process.stdout:
            with self.event:
                self.lines.append((time.monotonic(), line.split()))
                self.event.notify_all()

    def wait(self, word, after=0, seconds=5.0):
        """The first line starting with word, of those after the first ones."""
        end = time.monotonic() + seconds
        with self.event:
            while True:
                for index in range(after, len(self.lines)):
                    if self.lines[index][1][:1] == [word]:
                        return index, self.lines[index]
                left = end - time.monotonic()
                if left <= 0:
                    return None, None
                self.event.wait(left)

    def send(self, command):
        self.process.stdin.write(command + "\n")
        self.process.stdin.flush()

    def ask(self, command):
        count = len(self.lines)
        self.send(command)
        index, line = self.wait("done", count, 30)
        return line[0] if line else None

    def stop(self):
        self.process.kill()
        self.process.wait(5)


def read_dump():
    with open(DUMP, "rb") as file:
        data = file.read()
    # "P6\n<w> <h>\n255\n"
    first = data.index(b"\n")
    second = data.index(b"\n", first + 1)
    third = data.index(b"\n", second + 1)
    width, height = map(int, data[first + 1:second].split())
    return width, height, data[third + 1:]


class Frames(threading.Thread):
    """Every picture the output shows, measured with measure(w, h, pixels)."""

    def __init__(self, measure):
        super().__init__(daemon=True)
        self.measure = measure
        self.frames = []
        self.running = True
        self.start()

    def run(self):
        last = None
        while self.running:
            try:
                stat = os.stat(DUMP)
                key = (stat.st_ino, stat.st_mtime_ns, stat.st_size)
                if key != last:
                    last = key
                    seen = time.monotonic()
                    self.frames.append((seen, self.measure(*read_dump())))
            except (FileNotFoundError, ValueError):
                pass
            time.sleep(0.002)

    def finish(self):
        self.running = False
        self.join(5)
        return self.frames


def far(a, b):
    return abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2]) > 60


def background():
    width, height, pixels = read_dump()
    return pixels[(5 * width + 5) * 3:(5 * width + 5) * 3 + 3]


def run_along(pixels, width, height, fixed, vertical, bg, bar):
    """First and last window pixel along a column (vertical) or a row, and
    how many pixels of the bar's own colour end the window there."""
    if vertical:
        count = height
        at = lambda i: pixels[(i * width + fixed) * 3:(i * width + fixed) * 3 + 3]
    else:
        count = width
        at = lambda i: pixels[(fixed * width + i) * 3:(fixed * width + i) * 3 + 3]
    inside = [i for i in range(count) if far(at(i), bg)]
    if not inside:
        return None
    first, last = inside[0], inside[-1]
    # Pixels of the bar's own colour among the last 9 (at a fractional
    # scale, the outermost one can be blended)
    bar_length = sum(1 for i in range(max(first, last - 8), last + 1) if at(i) == bar)
    return first, last, bar_length


def drag(pointer, app_id, edge, scale, delay, client, x11):
    """A drag of the top or left edge of the window app_id; the checks."""
    box = windows()[app_id]["current"]
    x, y, w, h = box["x"], box["y"], box["width"], box["height"]
    vertical = edge == "top"
    bg = background()
    if vertical:
        # Measured along a column away from the pointer
        fixed = round((x + 40) * scale)
        grab = (x + w // 2, y + 4)
        path = [(0, -120, 30, 8), "pause 300", (0, 200, 40, 8), "pause 250", (0, -60, 12, 10)]
    else:
        fixed = round((y + 40) * scale)
        grab = (x + 4, y + h // 2)
        path = [(-120, 0, 30, 8), "pause 300", (200, 0, 40, 8), "pause 250", (-60, 0, 12, 10)]
    bar = BAR_BOTTOM if vertical else BAR_RIGHT
    measure = lambda width, height, pixels: run_along(pixels, width, height, fixed, vertical, bg, bar)
    start = measure(*read_dump())
    name = f"{'X11' if x11 else 'Wayland'} {app_id} ({delay} ms), {edge} edge, scale {scale}"
    if os.environ.get("RP_SAVE"):
        shutil.copy(DUMP, f"{os.environ['RP_SAVE']}/{app_id}-{scale}.ppm")
        print(f"debug: {name}: box {box} bg {bg} fixed {fixed} start {start}")
    if not start:
        check(False, f"{name}: the window is shown")
        return
    log_start = len(client.lines)
    frames = Frames(measure)
    pointer.ask(f"move {grab[0]} {grab[1]}")
    pointer.ask("pause 100")
    pointer.ask("down")
    gx, gy = grab
    last_motion = None
    for step in path:
        if isinstance(step, str):
            pointer.ask(step)
            continue
        dx, dy, steps, msec = step
        last_motion = pointer.ask(f"glide {gx} {gy} {gx + dx} {gy + dy} {steps} {msec}")
        gx, gy = gx + dx, gy + dy
    pointer.ask("up")
    time.sleep(1.2 + 3 * delay / 1000)
    shown = frames.finish()
    lines = client.lines[log_start:]

    moved = 20  # the sum of the path: the edge ends 20 px further in
    final = (round((y + moved) * scale) if vertical else round((x + moved) * scale))
    resized = [f for f in shown if f[1]]
    opposite = sorted({f[1][1] for f in resized})
    check(opposite == [start[1]], f"{name}: the opposite edge stays where it was ({start[1]})",
          f"shown at {opposite}")
    sizes = [f[1][1] - f[1][0] + 1 for f in resized]
    distinct = len(set(sizes))
    check(distinct >= 4, f"{name}: the window follows the pointer ({distinct} sizes shown)",
          f"sizes {sorted(set(sizes))}")

    # The sizes the client drew (Wayland) or was given (X11), in pixels
    if x11:
        given = {int(words[2 if vertical else 1]) for _, words in client.lines if words[:1] == ["configure"]}
        given.add(round((h if vertical else w) * scale))
    else:
        given = {int(words[3 if vertical else 2]) for _, words in client.lines if words[:1] == ["commit"]}
    if scale == 1 or x11:
        allowed = given
    else:
        allowed = {round(v * scale) + d for v in given for d in (-1, 0, 1)}
    wrong = sorted({s for s in sizes if s not in allowed})
    check(not wrong, f"{name}: every size shown is one the client {'was given' if x11 else 'drew'}",
          f"{wrong} not in {sorted(given)[:40]}")
    if not x11:
        nobar = sum(1 for f in resized if f[1][2] < 5)
        check(nobar == 0, f"{name}: the client's own bottom/right bar is always at the opposite edge",
                  f"{nobar} of {len(resized)} pictures without it")

    if x11 and any(words[:1] == ["request"] for _, words in client.lines):
        requests = [words for _, words in lines if words[:1] == ["request"]]
        piled = [words for words in requests if int(words[2]) > 0]
        check(requests and not piled,
              f"{name}: no _NET_WM_SYNC_REQUEST is sent while one is unanswered",
              f"{len(piled)} of {len(requests)}")
    if not x11:
        piled = [words for _, words in lines if words[:1] == ["configure"] and int(words[5]) > 0]
        if piled and os.environ.get("RP_SAVE"):
            for t, words in lines:
                print(f"debug: {int((t - lines[0][0]) * 1000)} {' '.join(words)}")
        check(not piled, f"{name}: no configure is sent while one is unacked",
              f"{len(piled)} of {sum(1 for _, w_ in lines if w_[:1] == ['configure'])}")

    # The time until the window shows the pointer's last position
    reached = next((t for t, m in resized if m[0] == final and t >= (last_motion or 0)), None)
    if reached is None:
        slack = 3 if x11 and scale != 1 else 1  # X11 sizes that round exactly
        reached = next((t for t, m in resized if abs(m[0] - final) <= slack and t >= (last_motion or 0)), None)
    lag = None if reached is None or last_motion is None else int((reached - last_motion) * 1000)
    bound = 2 * delay + 300
    check(lag is not None and lag <= bound,
          f"{name}: the moving edge reaches the pointer within {bound} ms ({lag} ms)",
          f"edge at {resized[-1][1][0] if resized else None}, wanted {final}")
    end = windows()[app_id]["current"]
    want = (y + moved, h - moved) if vertical else (x + moved, w - moved)
    got = (end["y"], end["height"]) if vertical else (end["x"], end["width"])
    if x11 and scale != 1:
        ok = abs(got[0] - want[0]) <= 2 and got[0] + got[1] == want[0] + want[1]
    else:
        ok = got == want
    check(ok, f"{name}: it ends at the last position", f"{got}, wanted {want}")


def wayland_window(app_id, delay, shadow=0):
    client = Process(CLIENT, "window", app_id, str(delay), str(shadow))
    until(lambda: app_id in windows())
    client.wait("commit")
    time.sleep(0.4)
    return client


def x11_window(name, delay, sync=False):
    client = Process(X11, name, str(delay), *(["sync"] if sync else []))
    until(lambda: name in windows(), 10)
    client.wait("draw", seconds=10)
    time.sleep(0.4)
    return client


def scenario(scale):
    layout = (int(1280 / scale), int(720 / scale))
    pointer = Process(CLIENT, "input", str(layout[0]), str(layout[1]))
    pointer.ask("move 2 2")
    for delay, shadow in ((40, 0), (150, 0), (150, 24)):
        for edge in ("top", "left"):
            app_id = f"slow{delay}{'s' if shadow else ''}{edge}"
            client = wayland_window(app_id, delay, shadow)
            drag(pointer, app_id, edge, scale, delay, client, False)
            client.stop()
            until(lambda: app_id not in windows())
    if X11:
        for delay, sync in ((40, False), (150, False), (150, True)):
            for edge in ("top", "left"):
                name = f"x11slow{delay}{'sync' if sync else ''}{edge}"
                client = x11_window(name, delay, sync)
                if name not in windows():
                    check(False, f"X11 {name} is mapped")
                    client.stop()
                    continue
                drag(pointer, name, edge, scale, delay, client, True)
                client.stop()
                until(lambda: name not in windows())
    pointer.stop()


def main():
    if not until(lambda: os.path.exists(DUMP), 5):
        check(False, "the output's picture is written")
        return 1
    scenario(1)
    if shutil.which("wlr-randr"):
        result = subprocess.run(["wlr-randr", "--output", "HEADLESS-1", "--scale", "1.125"],
                                capture_output=True, text=True, timeout=5)
        check(result.returncode == 0, "the output's scale is 1.125", result.stderr.strip())
        time.sleep(0.5)
        scenario(1.125)
    else:
        print("wlr-randr is not installed: no fractional scale")
    return 1 if failures else 0


sys.exit(main())
