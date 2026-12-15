#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/last-output/run.sh, run as the session command of a private
headless tessel-wc. The outputs are virtual ones named like a laptop's panel
(eDP-1) and monitors. Turning REFUSED on always fails (WLR_HEADLESS_REFUSE).
Prints "ok: …" / "FAIL: …"; exits 1 on a failure."""
import json
import shutil
import subprocess
import sys
import time

failures = 0


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition else f" ({detail})"), flush=True)
    failures += not condition


def key(name):
    subprocess.run(["wtype", "-k", name], check=True, timeout=5)


def outputs():
    """Name: (x, y) of an output that is on, None of one that is off."""
    reply = subprocess.run(["wlr-randr", "--json"], check=True, capture_output=True, text=True, timeout=5)
    return {o["name"]: (o["position"]["x"], o["position"]["y"]) if o["enabled"] else None for o in json.loads(reply.stdout)}


def on():
    return sorted(name for name, position in outputs().items() if position is not None)


def settle(expected, seconds=3.0):
    """The outputs that are on, once they are the expected ones and stay so."""
    end = time.monotonic() + seconds
    while time.monotonic() < end and on() != expected:
        time.sleep(0.05)
    time.sleep(0.3)
    return on()


def expect(expected, text):
    found = settle(sorted(expected))
    check(found == sorted(expected), text, f"on: {found}, expected {sorted(expected)}")


def randr(*args):
    return subprocess.run(["wlr-randr", *args], capture_output=True, timeout=5).returncode == 0


def main():
    keyboard = subprocess.Popen(["wtype", "-s", "60000"])
    time.sleep(0.3)
    key("F1")
    key("F2")
    key("F3")
    expect(["HEADLESS-1", "DP-7", "eDP-1", "DP-5"], "four outputs")
    key("F7")
    expect(["DP-7", "eDP-1", "DP-5"], "one unplugged, three left")

    check(randr("--output", "DP-7", "--off", "--output", "eDP-1", "--off"), "all but DP-5 turned off")
    expect(["DP-5"], "only DP-5 is on")
    key("F4")
    expect(["eDP-1"], "the last screen unplugged: the laptop panel comes on")

    key("F3")
    expect(["DP-5", "eDP-1"], "the monitor is back")
    check(randr("--output", "eDP-1", "--off"), "the panel can be turned off again")
    expect(["DP-5"], "and stays off")

    # A client that turns everything off means it
    check(randr("--output", "DP-5", "--off"), "every output turned off by a client")
    expect([], "they stay off")
    key("F6")
    expect([], "also when one that is off is unplugged")
    check(randr("--output", "DP-5", "--on"), "one turned on again")
    expect(["DP-5"], "DP-5 is on")

    # Asleep is not unplugged
    if shutil.which("wlopm"):
        key("F1")
        expect(["DP-5", "DP-7"], "another monitor")
        subprocess.run(["wlopm", "--off", "DP-5"], check=True, timeout=5)
        key("F6")
        time.sleep(0.5)
        states = subprocess.run(["wlopm"], check=True, capture_output=True, text=True, timeout=5).stdout.split("\n")
        check("DP-5 off" in states and "DP-7" not in outputs() and outputs()["eDP-1"] is None,
              "the other one unplugged: a screen that is asleep stays so, the panel stays off", f"{states} {outputs()}")
        subprocess.run(["wlopm", "--on", "DP-5"], check=True, timeout=5)
    else:
        print("wlopm is not installed: no check of sleeping screens")

    # "Panel off, monitor on", and the monitor does not work
    key("F5")
    time.sleep(0.5)
    check(randr("--output", "DP-5", "--off", "--output", "eDP-1", "--on", "--pos", "300,200"), "only the panel, at 300,200")
    expect(["eDP-1"], "only the panel is on")
    check(not randr("--output", "eDP-1", "--off", "--output", "REFUSED", "--on"), "a layout with a broken monitor is refused")
    expect(["eDP-1"], "the panel is still on")
    check(outputs().get("eDP-1") == (300, 200), "where it was", str(outputs()))
    check("REFUSED" in outputs() and outputs()["REFUSED"] is None, "the broken monitor is off", str(outputs()))

    keyboard.kill()
    keyboard.wait()
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
