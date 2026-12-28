#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/xsync/run.sh (issue #131), run as the session command of a
private headless tessel-wc (1280x720) with Xwayland, the compositor's debug
log in <wc.log>: _NET_WM_SYNC_REQUEST of wlroots' XWayland window manager.
A sync request goes before each size change, sync_done ("sync done" in the
log) comes once the client has set its counter, after 200 ms without an
answer, and sync is off after three timeouts in a row; a window without the
protocol gets none; the extended counter. Prints "ok: …" / "FAIL: …".
    check.py <dnd-switch-client> <xsync-client> <directory for logs> <wc.log>"""
import re
import subprocess
import sys
import time

CLIENT, XSYNC, LOGS, WCLOG = sys.argv[1:5]
RIGHT = 0x111
KEY_LEFTMETA = 125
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
        time.sleep(0.01)
    return bool(condition())


class Client:
    def __init__(self, name, *command):
        self.name = name
        self.path = f"{LOGS}/{name}.log"
        self.log = open(self.path, "w")
        self.process = subprocess.Popen(list(command), stdin=subprocess.PIPE, stdout=self.log, text=True)
        if not until(lambda: any(line.startswith("ready") for line in self.lines()), 10):
            raise SystemExit(f"{name} did not start: {self.lines()}")
        ready = [line for line in self.lines() if line.startswith("ready")][0].split()
        self.window = int(ready[1]) if len(ready) > 1 else None

    def lines(self):
        with open(self.path) as file:
            return file.read().splitlines()

    def mark(self):
        return len(self.lines())

    def since(self, mark):
        return [line for line in self.lines()[mark:] if line != "ok"]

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


def wc_lines():
    with open(WCLOG, errors="replace") as file:
        return file.read().splitlines()


def wc_sync(window, mark):
    """("request"|"done"|"timeout", serial) of a window in the compositor log"""
    out = []
    for line in wc_lines()[mark:]:
        m = re.search(r"X11 window (\d+): sync (request|done), serial (\d+)(.*)", line)
        if m and int(m.group(1)) == window:
            kind = m.group(2)
            if kind == "done" and "timed out" in m.group(4):
                kind = "timeout"
            counter = re.search(r"counter (-?\d+)", m.group(4))
            out.append((kind, int(m.group(3)), int(counter.group(1)) if counter else None))
    return out


def requests_precede_configures(lines):
    """Every configure line comes right after a request line"""
    previous = None
    configures = 0
    for line in lines:
        if line.startswith("configure"):
            configures += 1
            if previous is None or not previous.startswith("request"):
                return False, configures
        if line.startswith(("request", "configure")):
            previous = line
    return True, configures


def resize_once(client, w, h, delay):
    """A ConfigureRequest of the client, answered after <delay> ms"""
    client.do(f"delay {delay}")
    c, m = client.mark(), len(wc_lines())
    client.do(f"resize {w} {h}")
    until(lambda: f"configure {w} {h}" in client.since(c), 3)
    return c, m


pointer = Client("input", CLIENT, "input", "1280", "720")
syncwin = Client("sync", XSYNC, "syncwin", "sync")
extwin = Client("ext", XSYNC, "extwin", "ext", "300", "200")
plainwin = Client("plain", XSYNC, "plainwin", "plain", "200", "150")
time.sleep(0.5)

try:
    # A ConfigureRequest, answered at once
    c, m = resize_once(syncwin, 420, 320, 0)
    lines = syncwin.since(c)
    good, n = requests_precede_configures(lines)
    check(n == 1 and good, "a sync request goes before the new size", lines)
    req = [int(l.split()[1]) for l in lines if l.startswith("request")]
    check(until(lambda: ("done", req[-1], req[-1]) in wc_sync(syncwin.window, m), 2) if req else False,
          "sync_done once the counter has the serial", (lines, wc_sync(syncwin.window, m)))

    # Answered after 120 ms: no sync_done before the client's answer
    c, m = resize_once(syncwin, 440, 330, 120)
    time.sleep(0.06)
    early = [e for e in wc_sync(syncwin.window, m) if e[0] != "request"]
    answered_early = any(l.startswith("counter") for l in syncwin.since(c))
    check(not early and not answered_early, "no sync_done while the client draws", (early, syncwin.since(c)))
    check(until(lambda: any(e[0] == "done" for e in wc_sync(syncwin.window, m)), 2),
          "sync_done after a slow answer", wc_sync(syncwin.window, m))
    lines = syncwin.since(c)
    done = [e for e in wc_sync(syncwin.window, m) if e[0] == "done"]
    counter = [int(l.split()[2]) for l in lines if l.startswith("counter")]
    check(bool(done and counter and done[-1][1] == counter[-1] and done[-1][2] == counter[-1]),
          "sync_done is about the counter value the client set", (done, lines))
    check(not any(e[0] == "timeout" for e in wc_sync(syncwin.window, m)), "no timeout for 120 ms",
          wc_sync(syncwin.window, m))

    # An interactive resize (Super+Right drag from the lower right quarter),
    # the client answering after 30 ms
    syncwin.do("delay 30")
    time.sleep(0.2)
    c, m = syncwin.mark(), len(wc_lines())
    pointer.do("move 450 380")
    time.sleep(0.05)
    pointer.do(f"press {KEY_LEFTMETA}")
    pointer.do("mods 64")
    pointer.do(f"down {RIGHT}")
    for i in range(1, 13):
        pointer.do(f"move {450 + 6 * i} {380 + 5 * i}")
        time.sleep(0.03)
    pointer.do(f"up {RIGHT}")
    pointer.do(f"release {KEY_LEFTMETA}")
    pointer.do("mods 0")
    time.sleep(0.5)
    lines = syncwin.since(c)
    good, n = requests_precede_configures(lines)
    check(n >= 1, "the interactive resize changes the size", lines)
    check(good, "a sync request before each size of the interactive resize", lines)
    events = wc_sync(syncwin.window, m)
    reqs = [e[1] for e in events if e[0] == "request"]
    check(bool(reqs) and ("done", reqs[-1], reqs[-1]) in events,
          "sync_done for the last request of the interactive resize", events)
    check(not any(e[0] == "timeout" for e in events), "no timeout in the interactive resize", events)

    # A hung client: sync_done after 200 ms anyway; after three timeouts in a
    # row no more requests
    syncwin.do("answer 0")
    for i in range(3):
        c, m = resize_once(syncwin, 500 + 10 * i, 360, 0)
        t0 = time.monotonic()
        got = until(lambda: any(e[0] == "timeout" for e in wc_sync(syncwin.window, m)), 2)
        waited = time.monotonic() - t0
        check(got and waited > 0.12, f"timeout {i + 1}: sync_done after about 200 ms",
              (waited, wc_sync(syncwin.window, m), syncwin.since(c)))
    check(until(lambda: any("does not answer sync requests" in l for l in wc_lines()), 1),
          "sync is off after three timeouts", "")
    serials = [int(l.split()[1]) for l in syncwin.lines() if l.startswith("request")]
    check(all(a < b for a, b in zip(serials, serials[1:])), "every request has a new serial", serials)
    c, m = resize_once(syncwin, 560, 380, 0)
    lines = syncwin.since(c)
    check("configure 560 380" in lines and not any(l.startswith("request") for l in lines),
          "no sync request any more", lines)

    # A window without the protocol gets the new size and no request
    c, m = resize_once(plainwin, 260, 180, 0)
    lines = plainwin.since(c)
    check("configure 260 180" in lines and not any(l.startswith("request") for l in lines),
          "a window without _NET_WM_SYNC_REQUEST: the new size, no request", lines)
    check(not wc_sync(plainwin.window, 0), "no sync for it in the compositor", wc_sync(plainwin.window, 0))

    # The extended counter: the request says so, the serial is even
    c, m = resize_once(extwin, 340, 220, 20)
    until(lambda: any(e[0] == "done" for e in wc_sync(extwin.window, m)), 2)
    lines = extwin.since(c)
    req = [l.split() for l in lines if l.startswith("request")]
    check(bool(req) and req[-1][2] == "1" and int(req[-1][1]) % 2 == 0,
          "extended counter: flagged, even serial", lines)
    check(f"counter extended {req[-1][1]}" in lines if req else False, "the client sets its extended counter", lines)
    done = [e for e in wc_sync(extwin.window, m) if e[0] == "done"]
    check(bool(req and done and done[-1][1] == int(req[-1][1])), "sync_done on the extended counter",
          wc_sync(extwin.window, m))

    # Unmap while a request waits: sync_done (abandoned), nothing later
    extwin.do("answer 0")
    c, m = resize_once(extwin, 360, 240, 0)
    extwin.end()
    check(until(lambda: any(e[0] == "timeout" for e in wc_sync(extwin.window, m)), 1),
          "a window that goes away with a request pending", wc_sync(extwin.window, m))
finally:
    for client in (syncwin, plainwin, extwin, pointer):
        client.end()
    time.sleep(0.3)

sys.exit(1 if failures else 0)
