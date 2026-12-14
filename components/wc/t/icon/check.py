#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/icon/run.sh, run as the session command of a private
headless tessel-wc:

  check.py <x11-icon-window>

The control socket request "icon <size> <app id>" answers the icon a window
of that app id set itself (_NET_WM_ICON here, as Wine sets it for
battle.net.exe), as "icon":{"name","window","width","height","key","png"}
with a base64 PNG fitted into <size> pixels; every other reply carries
"icon":null and all carry "icon_supported":true. The dock shows it for
windows no desktop entry, Steam or Lutris game names. Prints "ok: …" /
"FAIL: …"; exits 1 on a failure."""
import base64
import json
import os
import socket
import struct
import subprocess
import sys
import tempfile
import time
import zlib

WINDOW = sys.argv[1]
RUNTIME, DISPLAY = os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]
SOCKET = os.path.join(RUNTIME, f"tessel-tiling-{DISPLAY}.sock")
APP = "battle.net.exe"
RED, BLUE, GREEN = (255, 0, 0, 255), (0, 0, 255, 255), (0, 255, 0, 255)
failures = 0


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition or not detail else f" ({detail})"), flush=True)
    failures += not condition
    return condition


def request(command):
    reply_dir = tempfile.mkdtemp(prefix="icon-", dir=RUNTIME)
    path = os.path.join(reply_dir, "r")
    with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as s:
        s.bind(path)
        s.settimeout(2)
        s.sendto(command.encode(), SOCKET)
        data = s.recv(65536)
    os.unlink(path)
    os.rmdir(reply_dir)
    return json.loads(data)


def png_pixels(data):
    """(width, height, rows of RGBA tuples) of a non-interlaced 8-bit RGBA or RGB PNG."""
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "not a PNG"
    pos, idat, header = 8, b"", None
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + length]
        pos += 12 + length
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat += body
    width, height, depth, color, _, _, interlace = header
    assert depth == 8 and color in (2, 6) and not interlace, f"PNG kind {header}"
    channels = 4 if color == 6 else 3
    raw, stride, rows, previous = zlib.decompress(idat), width * channels, [], bytearray(width * channels)
    for y in range(height):
        kind = raw[y * (stride + 1)]
        line = bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for x in range(stride):
            a = line[x - channels] if x >= channels else 0
            b = previous[x]
            c = previous[x - channels] if x >= channels else 0
            if kind == 1:
                line[x] = (line[x] + a) & 255
            elif kind == 2:
                line[x] = (line[x] + b) & 255
            elif kind == 3:
                line[x] = (line[x] + (a + b) // 2) & 255
            elif kind == 4:
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                line[x] = (line[x] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 255
        rows.append([tuple(line[i:i + channels]) + ((255,) if channels == 3 else ()) for i in range(0, stride, channels)])
        previous = line
    return width, height, rows


def icon(size, app=APP):
    reply = request(f"icon {size} {app}")
    return reply.get("error"), reply.get("icon")


def image(found):
    """(width, height, centre pixel) of an icon reply's PNG."""
    if not found or not found.get("png"):
        return None
    width, height, rows = png_pixels(base64.b64decode(found["png"]))
    return width, height, rows[height // 2][width // 2]


def wait(condition, seconds=5.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.1)
    return condition()


def main():
    status = request("status")
    check(status.get("icon_supported") is True and status.get("icon") is None,
          "status: icon_supported, no icon", json.dumps(status)[:300])
    check(icon(64) == ("", None), "no window yet: icon null", json.dumps(icon(64))[:200])
    check(request("icon 8 x")["error"] == "Invalid icon request.", "too small a size is refused")
    check(request("icon 64")["error"] == "Invalid icon request.", "a missing app id is refused")
    check(request("icon big battle.net.exe")["error"] == "Invalid icon request.", "a size that is no number is refused")

    client = subprocess.Popen([WINDOW, APP, "128:ffff0000,16:ff0000ff"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True)
    check(client.stdout.readline().strip() == "ready", "the X11 window mapped")
    found = wait(lambda: icon(64)[1])
    if check(found is not None, "the window's _NET_WM_ICON is answered", json.dumps(icon(64))[:200]):
        check(found["name"] == "" and isinstance(found["window"], int) and len(found["key"]) == 16,
              "name, window id and key", json.dumps({k: v for k, v in found.items() if k != "png"}))
        check((found["width"], found["height"]) == (64, 64) and image(found) == (64, 64, RED),
              "64 px: the 128 px image, scaled down", f"{image(found)}")
        windows = request("windows")["windows"]
        check(any(w["id"] == found["window"] and w["app_id"] == APP for w in windows), "window is the windows reply id")
        small = icon(16)[1]
        check(image(small) == (16, 16, BLUE), "16 px: the 16 px image", f"{image(small)}")
        large = icon(256)[1]
        check(image(large) == (128, 128, RED), "256 px: the largest image, never enlarged", f"{image(large)}")
        check(icon(64)[1]["key"] == found["key"], "the same icon keeps its key")
        check(icon(64, "BATTLE.NET.EXE") == ("", None), "another app id (case differs): null")
        check(request("windows").get("icon") is None, "windows: no icon")

        client.stdin.write("32:ff00ff00\n")
        client.stdin.flush()
        client.stdout.readline()
        changed = wait(lambda: (lambda f: f if f and f["key"] != found["key"] else None)(icon(64)[1]))
        check(image(changed) == (32, 32, GREEN), "a changed icon is answered with a new key", f"{image(changed)}")

        client.stdin.write("-\n")
        client.stdin.flush()
        client.stdout.readline()
        check(wait(lambda: icon(64)[1] is None), "the icon removed: null", json.dumps(icon(64))[:200])
    client.stdin.close()
    client.wait(timeout=10)
    check(wait(lambda: icon(64)[1] is None), "the window closed: null")
    return 1 if failures else 0


sys.exit(main())
