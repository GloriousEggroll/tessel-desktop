#!/usr/bin/python3 -I
"""The "Entire workspace" ScreenCast source end to end (issue #119), run by run.sh inside a
private headless tessel-wc with three outputs, a private D-Bus and a private PipeWire:

  HEADLESS-1  800x600   scale 1  at 0,0       (logical 800x600)    red
  HEADLESS-2  1200x800  scale 2  at 800,100   (logical 600x400)    green
  HEADLESS-3  640x480   scale 1  at 1400,-200, rotated 90° (logical 480x640): blue above yellow

The layout box is 1880x800 at 0,-200; at the largest scale (2) the stream is 3760x1600.
Checks the chooser record, the Start reply, the stream size and pixels (gaps black, the rotated
output upright), frames that keep coming, the stream following a layout change (HEADLESS-3
switched off: 1400x600, 2800x1200 pixels), and restoring "Entire workspace" without the chooser.
"""
import gi
gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402
import os
import signal
import subprocess
import sys
import time

R = sys.argv[1]
B = sys.argv[2]
BUS = os.environ["DBUS_SESSION_BUS_ADDRESS"]
CONNECTION = Gio.DBusConnection.new_for_address_sync(
    BUS, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION, None, None)
NAME = "org.freedesktop.impl.portal.desktop.tessel"
PATH = "/org/freedesktop/portal/desktop"
SC = "org.freedesktop.impl.portal.ScreenCast"

failures = []
checks = 0


def check(cond, what):
    global checks
    checks += 1
    print(("ok   " if cond else "FAIL ") + what, flush=True)
    if not cond:
        failures.append(what)


def call(path, iface, method, args, timeout=20):
    try:
        reply = CONNECTION.call_sync(NAME, path, iface, method, args, None, Gio.DBusCallFlags.NONE,
                                     timeout * 1000, None)
    except GLib.Error as error:
        print("call failed:", error.message, flush=True)
        return None
    return reply.unpack() if reply is not None else ()


def session(n):
    return "/org/freedesktop/portal/desktop/session/1_%d/t%d" % (n, n)


def start_cast(n, options):
    s = session(n)
    app = "org.example.Test"
    r = call(PATH, SC, "CreateSession", GLib.Variant("(oosa{sv})", ("/r/c%d" % n, s, app, {})))
    check(r is not None and r[0] == 0, "CreateSession %d answers 0" % n)
    r = call(PATH, SC, "SelectSources", GLib.Variant("(oosa{sv})", ("/r/s%d" % n, s, app, options)))
    check(r is not None and r[0] == 0, "SelectSources %d answers 0: %r" % (n, r))
    r = call(PATH, SC, "Start", GLib.Variant("(oossa{sv})", ("/r/t%d" % n, s, app, "", {})))
    check(r is not None and r[0] == 0, "Start %d answers 0" % n)
    return r[1] if r else {}


def stream_of(results):
    streams = results.get("streams", [])
    return streams[0] if streams else None


def close(n):
    call(session(n), "org.freedesktop.impl.portal.Session", "Close", None)


def u(value):
    return GLib.Variant("u", value)


def read_ppm(path):
    with open(path, "rb") as f:
        data = f.read()
    parts = data.split(b"\n", 3)
    w, h = map(int, parts[1].split())
    return w, h, parts[3]


def pixel(image, x, y):
    w, h, data = image
    i = (y * w + x) * 3
    return tuple(data[i:i + 3])


RED, GREEN, BLUE, YELLOW, BLACK = (255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0), (0, 0, 0)


def near(a, b):
    return all(abs(x - y) <= 8 for x, y in zip(a, b))


def expect_pixels(image, points, label):
    for (x, y), color, what in points:
        got = pixel(image, x, y)
        check(near(got, color), "%s: %s at %d,%d is %r (got %r)" % (label, what, x, y, color, got))


def wait_for(path, needle, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            if needle in open(path).read():
                return True
        except OSError:
            pass
        time.sleep(0.05)
    return False


def frames_lines(path):
    lines = open(path).read().splitlines()
    formats = [l.split()[1] for l in lines if l.startswith("format ")]
    counts = {}
    for l in lines:
        if l.startswith("frames "):
            _, n, size = l.split()
            counts[size] = counts.get(size, 0) + int(n)
    return formats, counts


def randr(*args):
    out = subprocess.run(["wlr-randr"] + list(args), capture_output=True, text=True, timeout=10)
    check(out.returncode == 0, "wlr-randr %s: %s" % (" ".join(args), out.stderr.strip()))


# 1. Choose "Entire workspace" in the chooser, with the cursor embedded and permission to keep it
with open(os.path.join(R, "choose"), "w") as f:
    f.write("Workspace: All displays\n")
results = start_cast(1, {"types": u(1), "cursor_mode": u(2), "persist_mode": u(2)})
records = open(os.path.join(R, "chooser-input")).read().splitlines()
print("chooser input:", records, flush=True)
check(len([r for r in records if r.startswith("Monitor: ")]) == 3 and records.count("Workspace: All displays") == 1,
      "the chooser is offered the three monitors and one workspace record")
check(records.index("Workspace: All displays") == len([r for r in records if r.startswith("Monitor: ")]),
      "the workspace record comes right after the monitors")
stream = stream_of(results)
check(stream is not None, "Start returns a stream")
node, props = stream
check(props.get("size") == (1880, 800), "stream size is the layout box 1880x800: %r" % (props.get("size"),))
check(props.get("position") == (0, -200), "stream position 0,-200: %r" % (props.get("position"),))
check(props.get("source_type") == 1, "source_type is MONITOR")
check(results.get("persist_mode") == 2, "persist_mode 2: %r" % results.get("persist_mode"))
restore = results.get("restore_data")
check(restore is not None and restore[0] == "wlroots" and restore[1] == 1, "restore_data offered: %r" % (restore,))
restore_dict = restore[2] if restore else {}
check(restore_dict.get("workspace") is True and restore_dict.get("output_name") == "",
      "restore_data says workspace, output_name empty: %r" % restore_dict)

# 2. Consume the stream
log = os.path.join(R, "pw-frames.log")
consumer = subprocess.Popen([os.path.join(B, "pw-frames"), str(node), R, "30"], stdout=open(log, "w"),
                            stderr=open(os.path.join(R, "pw-frames.err"), "w"))
check(wait_for(log, "wrote", 15), "frames arrive and one is saved")
time.sleep(2)
text = open(log).read()
check("format 3760x1600" in text, "negotiated 3760x1600 (1880x800 at scale 2)")
image = read_ppm(os.path.join(R, "frame-3760x1600.ppm"))
expect_pixels(image, [
    ((800, 1000), RED, "HEADLESS-1 (middle)"),
    ((1599, 1599), RED, "HEADLESS-1 (bottom right corner)"),
    ((2200, 1000), GREEN, "HEADLESS-2 (middle)"),
    ((1600, 600), GREEN, "HEADLESS-2 (top left corner)"),
    ((3280, 320), BLUE, "HEADLESS-3 top half (upright)"),
    ((3280, 960), YELLOW, "HEADLESS-3 bottom half (upright)"),
    ((2801, 5), BLUE, "HEADLESS-3 (top left corner)"),
    ((100, 100), BLACK, "gap above HEADLESS-1"),
    ((2000, 200), BLACK, "gap above HEADLESS-2"),
    ((2000, 1500), BLACK, "gap below HEADLESS-2"),
    ((3000, 1500), BLACK, "gap below HEADLESS-3"),
], "3 outputs")

# 3. Switch HEADLESS-3 off: the stream follows the layout (1400x600 at scale 2)
randr("--output", "HEADLESS-3", "--off")
check(wait_for(log, "format 2800x1200", 10), "renegotiated to 2800x1200 after HEADLESS-3 went off")
check(wait_for(log, "frame-2800x1200.ppm", 10), "frames arrive at the new size")
time.sleep(2)
consumer.send_signal(signal.SIGTERM)
consumer.wait(timeout=10)
formats, counts = frames_lines(log)
print("formats", formats, "frames", counts, flush=True)
check(counts.get("3760x1600", 0) >= 10, "at least 10 frames at 3760x1600 (got %d)" % counts.get("3760x1600", 0))
check(counts.get("2800x1200", 0) >= 10, "at least 10 frames at 2800x1200 (got %d)" % counts.get("2800x1200", 0))
image = read_ppm(os.path.join(R, "frame-2800x1200.ppm"))
expect_pixels(image, [
    ((800, 600), RED, "HEADLESS-1"),
    ((2200, 600), GREEN, "HEADLESS-2"),
    ((2000, 100), BLACK, "gap above HEADLESS-2"),
    ((2000, 1100), BLACK, "gap below HEADLESS-2"),
], "2 outputs")
close(1)

# 4. Restore "Entire workspace": no chooser, the current layout
os.unlink(os.path.join(R, "chooser-input"))
restore_data = GLib.Variant("(suv)", ("wlroots", 1, GLib.Variant("a{sv}", {
    "output_name": GLib.Variant("s", ""), "workspace": GLib.Variant("b", True)})))
results = start_cast(2, {"types": u(1), "cursor_mode": u(1), "persist_mode": u(2), "restore_data": restore_data})
check(not os.path.exists(os.path.join(R, "chooser-input")), "restoring does not run the chooser")
stream = stream_of(results)
check(stream is not None and stream[1].get("size") == (1400, 600),
      "the restored stream is the current layout 1400x600: %r" % (stream and stream[1].get("size"),))
check(results.get("restore_data", (None, None, {}))[2].get("workspace") is True, "the restored session can be restored again")
close(2)

# 5. RemoteDesktop on the workspace stream: an absolute pointer position in stream coordinates
#    lands at that place of the layout, and the embedded cursor is drawn there in the stream.
RD = "org.freedesktop.impl.portal.RemoteDesktop"
s4 = session(4)
app = "org.example.Test"
r = call(PATH, RD, "CreateSession", GLib.Variant("(oosa{sv})", ("/r/rc4", s4, app, {})))
check(r is not None and r[0] == 0, "RemoteDesktop.CreateSession answers 0")
r = call(PATH, RD, "SelectDevices", GLib.Variant("(oosa{sv})", ("/r/rd4", s4, app, {"types": u(2)})))
check(r is not None and r[0] == 0, "RemoteDesktop.SelectDevices (pointer) answers 0")
r = call(PATH, SC, "SelectSources", GLib.Variant("(oosa{sv})", ("/r/rs4", s4, app, {"types": u(1), "cursor_mode": u(2)})))
check(r is not None and r[0] == 0, "ScreenCast.SelectSources on the remote desktop session answers 0")
r = call(PATH, RD, "Start", GLib.Variant("(oossa{sv})", ("/r/rt4", s4, app, "", {})))
check(r is not None and r[0] == 0, "RemoteDesktop.Start answers 0")
stream = stream_of(r[1]) if r else None
check(stream is not None and stream[1].get("size") == (1400, 600), "remote desktop stream 1400x600: %r" % (stream,))
log = os.path.join(R, "pw-frames-rd.log")
consumer = subprocess.Popen([os.path.join(B, "pw-frames"), str(stream[0]), R, "30"], stdout=open(log, "w"),
                            stderr=open(os.path.join(R, "pw-frames-rd.err"), "w"))
check(wait_for(log, "wrote", 15), "remote desktop stream frames arrive")


def pointer_to(x, y):
    call(PATH, RD, "NotifyPointerMotionAbsolute", GLib.Variant("(oa{sv}udd)", (s4, {}, stream[0], x, y)))


def snapshot(n):
    consumer.send_signal(signal.SIGUSR1)
    check(wait_for(log, "snap-%d.ppm" % n, 10), "snapshot %d" % n)
    return read_ppm(os.path.join(R, "snap-%d.ppm" % n))


def not_green_near(image, x, y, size=40):
    return sum(1 for dy in range(size) for dx in range(size) if not near(pixel(image, x + dx, y + dy), GREEN))


# stream 1100,300 is layout 1100,300: inside HEADLESS-2, image pixel 2200,600
pointer_to(50, 550)
time.sleep(0.3)
before = snapshot(1)
pointer_to(1100, 300)
time.sleep(0.3)
after = snapshot(2)
check(not_green_near(before, 2200, 600) == 0, "no cursor at 2200,600 before the pointer moves there")
cursor_pixels = not_green_near(after, 2200, 600)
check(cursor_pixels > 20, "the embedded cursor is drawn at 2200,600 on HEADLESS-2 (%d pixels)" % cursor_pixels)
check(not_green_near(after, 2400, 800) == 0, "and nowhere else near it")
consumer.send_signal(signal.SIGTERM)
consumer.wait(timeout=10)
call(s4, "org.freedesktop.impl.portal.Session", "Close", None)

# 6. One output left: the workspace record is not offered (it would be that output)
os.unlink(os.path.join(R, "choose"))
randr("--output", "HEADLESS-2", "--off")
time.sleep(0.5)
results = start_cast(3, {"types": u(1)})
records = open(os.path.join(R, "chooser-input")).read().splitlines()
check("Workspace: All displays" not in records, "with one output there is no workspace record: %r" % records)
close(3)

print("%d checks, %d failures" % (checks, len(failures)), flush=True)
sys.exit(1 if failures else 0)
