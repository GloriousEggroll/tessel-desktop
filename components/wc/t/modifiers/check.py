#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/modifiers/run.sh, run as the session command of a private
headless tessel-wc:

  check.py <wtype>

The control socket request "modifiers" answers the keyboard modifiers held
now ("shift", "ctrl", "alt", "logo"); every other reply carries
"modifiers": null. The dock asks it to step the volume by 1 % while Shift is
held, since a panel never has keyboard focus. Modifiers are held with wtype
(a virtual keyboard). Prints "ok: …" / "FAIL: …"; exits 1 on a failure."""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

WTYPE = sys.argv[1]
RUNTIME, DISPLAY = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
SOCKET = os.path.join(RUNTIME, f"tessel-tiling-{DISPLAY}.sock")
failures = 0


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition or not detail else f" ({detail})"), flush=True)
    failures += not condition
    return condition


def request(command):
    reply_dir = tempfile.mkdtemp(prefix="mod-", dir=RUNTIME)
    path = os.path.join(reply_dir, "r")
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
        s.bind(path)
        s.settimeout(2)
        s.sendto(command.encode(), SOCKET)
        data = s.recv(65536)
    os.unlink(path)
    os.rmdir(reply_dir)
    return json.loads(data)


def held():
    reply = request("modifiers")
    return reply["error"], reply["modifiers"]


def wait(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


NONE = {"shift": False, "ctrl": False, "alt": False, "logo": False}


def hold(*names):
    """wtype holding `names` for 3 s on a virtual keyboard."""
    args = [WTYPE]
    for name in names:
        args += ["-M", name]
    args += ["-s", "3000"]
    for name in reversed(names):
        args += ["-m", name]
    return subprocess.Popen(args)


def main():
    status = request("status")
    check(status.get("modifiers_supported") is True and status.get("modifiers") is None,
          "status: modifiers_supported, no modifiers", json.dumps(status)[:300])
    check(request("windows").get("modifiers") is None, "windows: no modifiers")
    check(held() == ("", NONE), "nothing held", json.dumps(held()))

    keyboard = hold("shift")
    check(wait(lambda: held() == ("", {**NONE, "shift": True})), "Shift held", json.dumps(held()))
    keyboard.wait(timeout=10)
    check(wait(lambda: held() == ("", NONE)), "Shift released", json.dumps(held()))

    keyboard = hold("ctrl", "logo")
    check(wait(lambda: held() == ("", {**NONE, "ctrl": True, "logo": True})), "Ctrl and Super held", json.dumps(held()))
    keyboard.wait(timeout=10)
    check(wait(lambda: held() == ("", NONE)), "Ctrl and Super released", json.dumps(held()))
    return 1 if failures else 0


sys.exit(main())
