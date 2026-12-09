#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/send-output/run.sh, run as the session command of a private
headless tessel-wc with two outputs (HEADLESS-1 and HEADLESS-2; a 100 px
panel at the top of the one the windows do not start on, so the usable
areas differ):

  check.py <wl-window> <tessel-wc> <wtype or "">

A normal, a too-large, a maximized, a fullscreen and a minimized Wayland
window are moved with the control socket request send-window-output and
checked with the windows reply (output, geometry, state, focus); then the
error replies, a move with tiling on and, when wtype is installed, the
MoveToOutput keyboard default. Prints "ok: …" / "FAIL: …"; exits 1 on a
failure."""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

WINDOW, WC, WTYPE = sys.argv[1], sys.argv[2], sys.argv[3] if len(sys.argv) > 3 else ""
RUNTIME, DISPLAY = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
SOCKET = os.path.join(RUNTIME, f"tessel-tiling-{DISPLAY}.sock")
failures = 0
children = []


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition or not detail else f" ({detail})"), flush=True)
    failures += not condition
    return condition


def request(command):
    reply_dir = tempfile.mkdtemp(prefix="so-", dir=RUNTIME)
    path = os.path.join(reply_dir, "r")
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
        s.bind(path)
        s.settimeout(2)
        s.sendto(command.encode(), SOCKET)
        data = s.recv(65536)
    os.unlink(path)
    os.rmdir(reply_dir)
    return json.loads(data)


def windows():
    return request("windows")["windows"]


def window(app_id):
    found = [w for w in windows() if w["app_id"] == app_id]
    return found[0] if found else None


def wait(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


def start(*args):
    child = subprocess.Popen([WINDOW, *args], stdout=subprocess.PIPE, text=True)
    children.append(child)
    line = child.stdout.readline().strip()
    if line != "ready":
        raise SystemExit(f"FAIL: {args} did not start ({line!r})")
    return child


def box(w):
    return (w["x"], w["y"], w["width"], w["height"])


def inside(w, area):
    return (area["x"] <= w["x"] and area["y"] <= w["y"] and w["x"] + w["width"] <= area["x"] + area["width"]
            and w["y"] + w["height"] <= area["y"] + area["height"])


def settled(app_id, output):
    """The window on `output`, once the client has drawn the configured size."""
    def ready():
        w = window(app_id)
        return w if w and w["output_name"] == output and w["current"] == {k: w[k] for k in ("x", "y", "width", "height")} else None
    return wait(ready)


def send(app_id, output, expect=""):
    w = window(app_id)
    reply = request(f"send-window-output {w['id']} {output}")
    check(reply["error"] == expect, f"send-window-output {app_id} {output}: error {expect!r}", reply["error"])
    return reply


PANEL = [""]


def full(v):
    """The whole output of window entry v (its usable area, with the panel)."""
    panel = 100 if v["output_name"] == PANEL[0] else 0
    return (v["workarea"]["x"], v["workarea"]["y"] - panel, v["workarea"]["width"], v["workarea"]["height"] + panel)


def other(name):
    return "HEADLESS-2" if name == "HEADLESS-1" else "HEADLESS-1"


def main():
    status = request("status")
    check(status.get("send_output_supported") is True and status.get("send_window_supported") is True,
          "replies carry send_output_supported", json.dumps(status)[:300])
    start("normal", "so-normal", "400", "300")
    start("normal", "so-big", "1200", "700")
    start("maximized", "so-max")
    start("fullscreen", "so-full")
    start("minimized", "so-min")
    time.sleep(0.5)
    every = windows()
    check(all("output_name" in w for w in every) and len(every) == 5, "every windows entry has output_name",
          json.dumps(every)[:400])
    for app_id in ("so-normal", "so-big", "so-max", "so-full", "so-min"):
        w = window(app_id)
        check(w is not None and w["output_name"] in ("HEADLESS-1", "HEADLESS-2"), f"{app_id} is listed with an output",
              json.dumps(w))
    # A normal window at 100,80 of the output at the layout origin (window rule), 400x300.
    first = window("so-normal")["output_name"]
    second = PANEL[0] = other(first)
    start_place = settled("so-normal", first)
    check(start_place is not None and (start_place["x"], start_place["y"]) == (100, 80) and start_place["workarea"]["y"] == 0,
          f"so-normal starts at 100,80 of {first}", json.dumps(windows()))
    # A 100 px panel on the other output: its usable area is smaller.
    start("panel", second, "100")
    time.sleep(0.3)
    one = start_place["workarea"]
    send("so-normal", second)
    w = settled("so-normal", second)
    two = w["workarea"] if w else None
    if check(w is not None, f"so-normal is on {second}", json.dumps(window("so-normal"))):
        check(two["height"] == one["height"] - 100 and two["width"] == one["width"] and two["x"] != one["x"],
              f"{second}'s usable area leaves the panel out", f"{one} {two}")
        fx = (start_place["x"] - one["x"]) / (one["width"] - 400)
        fy = (start_place["y"] - one["y"]) / (one["height"] - 300)
        expect = (two["x"] + round(fx * (two["width"] - 400)), two["y"] + round(fy * (two["height"] - 300)), 400, 300)
        check(abs(w["x"] - expect[0]) <= 1 and abs(w["y"] - expect[1]) <= 1 and (w["width"], w["height"]) == (400, 300),
              "so-normal keeps its relative position, scaled into the usable area", f"{box(w)} expected {expect}")
        check(w["active"] and not w["fullscreen"] and not w["maximized"], "so-normal is focused and still normal", json.dumps(w))
    send("so-normal", first)
    w = settled("so-normal", first)
    check(w is not None and abs(w["x"] - start_place["x"]) <= 1 and abs(w["y"] - start_place["y"]) <= 1,
          "so-normal comes back to where it was", json.dumps(w))
    # The same output: success, nothing changes.
    before = box(window("so-normal"))
    send("so-normal", first)
    time.sleep(0.3)
    check(box(window("so-normal")) == before, "its own output changes nothing")

    # 1200x700 fits the first output, not the second's usable area: smaller, fully on it.
    big = settled("so-big", first)
    check(big is not None and big["height"] == 700, f"so-big is 1200x700 on {first}", json.dumps(window("so-big")))
    send("so-big", second)
    w = wait(lambda: (lambda v: v if v and v["output_name"] == second and v["height"] <= v["workarea"]["height"]
                      and v["current"]["height"] == v["height"] else None)(window("so-big")))
    check(w is not None and inside(w, w["workarea"]) and inside(w["current"], w["workarea"]) and w["height"] == 620
          and w["width"] == 1200, f"so-big is made 1200x620 and fully inside {second}'s usable area", json.dumps(window("so-big")))

    # Maximized: stays maximized and fills the usable area there.
    m = window("so-max")
    target = other(m["output_name"])
    send("so-max", target)
    w = settled("so-max", target)
    check(w is not None and w["maximized"] and box(w) == (w["workarea"]["x"], w["workarea"]["y"], w["workarea"]["width"],
                                                         w["workarea"]["height"]),
          f"so-max stays maximized and fills {target}'s usable area", json.dumps(window("so-max")))
    check(w is not None and w["active"], "so-max is focused")

    # Fullscreen: stays fullscreen and fills the whole output (also under the panel).
    f = window("so-full")
    target = other(f["output_name"])
    send("so-full", target)
    w = settled("so-full", target)
    check(w is not None and w["fullscreen"] and box(w) == full(w), f"so-full stays fullscreen and fills {target}",
          json.dumps(window("so-full")))
    check(w is not None and w["active"], "so-full is focused")

    # Minimized: restored there.
    n = window("so-min")
    check(n["minimized"], "so-min starts minimized", json.dumps(n))
    target = other(n["output_name"])
    send("so-min", target)
    w = wait(lambda: (lambda v: v if v and not v["minimized"] and v["output_name"] == target else None)(window("so-min")))
    check(w is not None and w["visible"] and inside(w, w["workarea"]), f"so-min is restored on {target}", json.dumps(window("so-min")))

    # Errors.
    normal = window("so-normal")
    for command, error in ((f"send-window-output 999999 HEADLESS-1", "No such window."),
                           (f"send-window-output x HEADLESS-1", "No such window."),
                           (f"send-window-output {normal['id']}x HEADLESS-1", "No such window."),
                           (f"send-window-output {normal['id']} NOPE-1", "No such output."),
                           (f"send-window-output {normal['id']} ", "No such output."),
                           (f"send-window-output {normal['id']}", "No such output.")):
        reply = request(command)
        check(reply["error"] == error, f"{command!r}: {error}", reply["error"])
    check(box(window("so-normal")) == box(normal), "refused requests leave the window alone")

    # Window tiling on: a tiled window goes into the other output's tiling.
    request("enable")
    w = wait(lambda: (lambda v: v if v and v["tiled"] else None)(window("so-normal")))
    if check(w is not None, "so-normal is tiled with tiling on", json.dumps(window("so-normal"))):
        target = other(w["output_name"])
        send("so-normal", target)
        w = wait(lambda: (lambda v: v if v and v["tiled"] and v["output_name"] == target and inside(v, v["workarea"])
                          and v["current"]["x"] == v["x"] else None)(window("so-normal")))
        check(w is not None, f"so-normal is tiled on {target}", json.dumps(window("so-normal")))
    request("disable")
    time.sleep(0.3)

    # The keyboard default Super+Ctrl+Shift+Right (MoveToOutput, wrap): the same move.
    if WTYPE:
        keyboard = subprocess.Popen([WTYPE, "-s", "60000"])
        time.sleep(0.5)
        f = window("so-full")
        request(f"send-window-output {f['id']} {other(f['output_name'])}")
        f = settled("so-full", other(f["output_name"]))
        target = other(f["output_name"])
        subprocess.run([WTYPE, "-M", "logo", "-M", "ctrl", "-M", "shift", "-k", "Right", "-m", "shift", "-m", "ctrl", "-m", "logo"],
                       timeout=10)
        w = settled("so-full", target)
        check(w is not None and w["fullscreen"] and box(w) == full(w), f"Super+Ctrl+Shift+Right moves the fullscreen window to {target}",
              json.dumps(window("so-full")))
        # A floating window: Super+Ctrl+Shift+Left (wrap) brings it back to its relative place.
        normal = window("so-normal")
        request(f"send-window-output {normal['id']} {other(normal['output_name'])}")
        moved = settled("so-normal", other(normal["output_name"]))
        subprocess.run([WTYPE, "-M", "logo", "-M", "ctrl", "-M", "shift", "-k", "Left", "-m", "shift", "-m", "ctrl", "-m", "logo"],
                       timeout=10)
        w = settled("so-normal", normal["output_name"])
        check(moved is not None and w is not None and abs(w["x"] - normal["x"]) <= 1 and abs(w["y"] - normal["y"]) <= 1
              and (w["width"], w["height"]) == (normal["width"], normal["height"]),
              "Super+Ctrl+Shift+Left keeps a floating window's relative position", f"{json.dumps(normal)} -> {json.dumps(window('so-normal'))}")
        keyboard.kill()
    else:
        print("skipped: no wtype, the MoveToOutput keyboard default is not checked")


try:
    main()
except Exception as error:  # noqa: BLE001 - reported as a failure
    check(False, f"exception {error!r}")
finally:
    for child in children:
        child.kill()
# session.sh records the exit status and then stops the compositor: calling
# --exit here raced that record (the compositor killed session.sh first).
sys.exit(1 if failures else 0)
