#!/usr/bin/python3 -I
# SPDX-License-Identifier: GPL-2.0-only
"""The checks of t/mirror/run.sh, run as the session command of a private
headless tessel-wc with two outputs: HEADLESS-1 (S, the source) and HEADLESS-2
(M, the mirror). Prints "ok: …" / "FAIL: …"; exits 1 on a failure.
    check.py <mirror-client> <tessel-wc> <directory of WLR_HEADLESS_DUMP>"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time

CLIENT, WC, SHOWN = sys.argv[1:4]
S, M = "HEADLESS-1", "HEADLESS-2"
RED, GREEN, BLUE, WHITE = (255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)
YELLOW, BLACK = (255, 255, 0), (0, 0, 0)
failures = 0


def check(condition, text, detail=""):
    global failures
    print(("ok: " if condition else "FAIL: ") + text + ("" if condition else f" ({detail})"), flush=True)
    failures += not condition


def ask(request):
    """One request to the control socket."""
    runtime = os.environ["XDG_RUNTIME_DIR"]
    with tempfile.TemporaryDirectory(dir=runtime, prefix="q-") as directory, \
            socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as sock:
        sock.bind(directory + "/r")
        sock.settimeout(5)
        sock.sendto(request.encode(), f"{runtime}/tessel-tiling-{os.environ['WAYLAND_DISPLAY']}.sock")
        return json.loads(sock.recv(65536))


def mirrors():
    return {m["output"]: (m["source"], m["active"]) for m in ask("status")["mirrors"]}


def accept(request, text):
    error = ask(request)["error"]
    check(error == "", text, error)


def refuse(request, expected, text):
    error = ask(request)["error"]
    check(error == expected, text, f"{error!r}, expected {expected!r}")


def until(condition, seconds=3.0):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if condition():
            return True
        time.sleep(0.03)
    return bool(condition())


def wl_outputs():
    return sorted(subprocess.run([CLIENT, "outputs"], check=True, capture_output=True, text=True, timeout=5).stdout.split())


def expect_outputs(expected, text):
    check(until(lambda: wl_outputs() == sorted(expected)), text, f"{wl_outputs()}, expected {sorted(expected)}")


def heads():
    reply = subprocess.run(["wlr-randr", "--json"], check=True, capture_output=True, text=True, timeout=5)
    return {o["name"]: o for o in json.loads(reply.stdout)}


def randr(*args):
    result = subprocess.run(["wlr-randr", *args], capture_output=True, text=True, timeout=5)
    return result.returncode == 0


def key(name):
    subprocess.run(["wtype", "-k", name], check=True, timeout=5)


def client(*args):
    process = subprocess.Popen([CLIENT, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    return process, process.stdout.readline().strip()


def stop(process):
    process.kill()
    process.wait()


def picture(name):
    """(width, height, pixels) of what the panel shows, None while it is off."""
    try:
        with open(f"{SHOWN}/{name}.ppm", "rb") as file:
            data = file.read()
    except FileNotFoundError:
        return None
    magic, size, depth, pixels = data.split(b"\n", 3)
    width, height = map(int, size.split())
    return width, height, pixels


# How a pixel as seen maps to the panel, by wl_output transform
def panel(x, y, width, height, transform):
    """Of a picture as seen of width x height."""
    return {
        "normal": (x, y), "90": (y, width - 1 - x), "180": (width - 1 - x, height - 1 - y), "270": (height - 1 - y, x),
        "flipped": (width - 1 - x, y), "flipped-90": (y, x),
        "flipped-180": (x, height - 1 - y), "flipped-270": (height - 1 - y, width - 1 - x),
    }[transform]


def pixel(image, x, y, transform="normal"):
    """The colour at x, y as seen on a screen mounted with that transform."""
    width, height, data = image
    seen = (height, width) if "90" in transform or "270" in transform else (width, height)
    px, py = panel(x, y, *seen, transform)
    start = (py * width + px) * 3
    return tuple(data[start:start + 3])


def seen_size(image, transform):
    width, height, _ = image
    return (height, width) if "90" in transform or "270" in transform else (width, height)


def wrong(image, source, transform="normal", colours=(RED, GREEN, BLUE, WHITE)):
    """What is wrong with the mirror of a source of that size (as seen) that
    shows four quarters: "" when nothing is."""
    if image is None:
        return "it is off"
    width, height = seen_size(image, transform)
    scale = min(width / source[0], height / source[1])
    w, h = round(source[0] * scale), round(source[1] * scale)
    x, y = (width - w) // 2, (height - h) // 2
    spots = []
    for (fx, fy), colour in zip([(0, 0), (1, 0), (0, 1), (1, 1)], colours):
        # The quarter's middle, and near each of its corners
        for ax in (0.02, 0.25, 0.48):
            for ay in (0.02, 0.25, 0.48):
                spots.append((x + int(w * (ax + fx * 0.5)), y + int(h * (ay + fy * 0.5)), colour))
    # The bars: just outside the picture and at the screen's corners
    if x > 1:
        spots += [(x - 2, height // 2, BLACK), (x + w + 1, height // 2, BLACK)]
    if y > 1:
        spots += [(width // 2, y - 2, BLACK), (width // 2, y + h + 1, BLACK)]
    if x > 1 or y > 1:
        spots += [(0, 0, BLACK), (width - 1, 0, BLACK), (0, height - 1, BLACK), (width - 1, height - 1, BLACK)]
    for sx, sy, colour in spots:
        found = pixel(image, sx, sy, transform)
        if max(abs(a - b) for a, b in zip(found, colour)) > 3:
            return f"{found} at {sx},{sy} of {width}x{height}, expected {colour}"
    return ""


def expect_mirror(source, text, transform="normal", name=M, **colours):
    until(lambda: wrong(picture(name), source, transform, **colours) == "")
    problem = wrong(picture(name), source, transform, **colours)
    check(problem == "", text, problem)


def commits(name, seconds):
    """How often an output got a new picture in that time."""
    count, last, end = 0, None, time.monotonic() + seconds
    while time.monotonic() < end:
        try:
            stamp = os.stat(f"{SHOWN}/{name}.ppm")
        except FileNotFoundError:
            continue
        stamp = (stamp.st_ino, stamp.st_mtime_ns)
        count += last is not None and stamp != last
        last = stamp
        time.sleep(0.002)
    return count


def main():
    keyboard = subprocess.Popen(["wtype", "-s", "170000"])
    time.sleep(0.3)
    reply = ask("status")
    check(reply.get("mirror_supported") is True and reply["mirrors"] == [], "nothing is mirrored at first", str(reply))
    check(randr("--output", S, "--custom-mode", "800x600", "--pos", "0,0", "--output", M, "--custom-mode", "800x600", "--pos", "800,0"),
          "two outputs of 800x600")
    expect_outputs([S, M], "both are wl_outputs")
    pattern, line = client("pattern", S)
    check(line == "ready", "the source shows a pattern", line)

    # ------------------------------------------------------------ the picture
    accept(f"mirror-output {M} {S}", "the mirror is accepted")
    check(mirrors() == {M: (S, True)}, "and reported", str(mirrors()))
    expect_mirror((800, 600), "the same picture at the same size")
    expect_outputs([S], "the mirror is no wl_output")
    head = heads()[M]
    check(head["enabled"] and (head["position"]["x"], head["position"]["y"]) == (0, 0),
          "output management still has it, where its source is", str(head["position"]))

    for size in ("1280x720", "640x480", "480x800", "1023x577"):
        check(randr("--output", M, "--custom-mode", size), f"the mirror at {size}")
        expect_mirror((800, 600), f"  scaled to fit {size}, centred on black")
    for transform in ("90", "180", "270", "flipped", "flipped-90", "flipped-180", "flipped-270"):
        check(randr("--output", M, "--custom-mode", "1280x720", "--transform", transform), f"the mirror turned: {transform}")
        expect_mirror((800, 600), f"  upright on the turned mirror ({transform})", transform)
    check(randr("--output", M, "--transform", "normal", "--scale", "1.5"), "the mirror's scale")
    expect_mirror((800, 600), "  changes nothing")
    for transform in ("90", "180", "270", "flipped", "flipped-90", "flipped-270"):
        check(randr("--output", S, "--transform", transform), f"the source turned: {transform}")
        size = (600, 800) if "90" in transform or "270" in transform else (800, 600)
        expect_mirror(size, f"  the picture is upright ({transform})")
    check(randr("--output", M, "--transform", "90"), "both turned")
    expect_mirror((600, 800), "  still upright", "90")
    check(randr("--output", M, "--transform", "normal", "--output", S, "--transform", "normal", "--scale", "1.25"), "the source at scale 1.25")
    expect_mirror((800, 600), "  the whole picture")
    check(randr("--output", S, "--scale", "1", "--custom-mode", "1600x500"), "the source at 1600x500")
    expect_mirror((1600, 500), "  the whole picture, wide")
    check(randr("--output", S, "--custom-mode", "800x600", "--output", M, "--custom-mode", "800x600"), "both as at first")
    expect_mirror((800, 600), "  the same picture")
    expect_outputs([S], "all that time the mirror was no wl_output")

    # ------------------------------------------------------------ the pointer
    before = picture(S)  # the mirror has the pointer in it already
    pointer, line = client("pointer", "200", "150", "800", "600")
    check(line == "ready", "the pointer is moved", line)

    def differing(image):
        """The box of pixels that are not the pattern's."""
        spots = [(i % 800, i // 800) for i in range(800 * 600) if image[2][i * 3:i * 3 + 3] != before[2][i * 3:i * 3 + 3]]
        return (min(x for x, _ in spots), min(y for _, y in spots), max(x for x, _ in spots), max(y for _, y in spots)) if spots else None

    def near(x, y):
        box = differing(picture(M))
        return box is not None and abs(box[0] - x) < 20 and abs(box[1] - y) < 20 and box[2] - box[0] < 64 and box[3] - box[1] < 64
    check(until(lambda: near(200, 150)), "the mirror shows the pointer there", str(differing(picture(M))))
    check(differing(picture(S)) is None, "which the source's picture does not have: it is on a hardware plane", str(differing(picture(S))))
    stop(pointer)
    pointer, line = client("pointer", "600", "400", "800", "600")
    check(until(lambda: near(600, 400)), "and follows it", str(differing(picture(M))))
    stop(pointer)
    parked, _ = client("pointer", "799", "599", "800", "600")
    time.sleep(0.3)

    # --------------------------------------------------------------- the pace
    check(commits(M, 1.0) == 0, "nothing is drawn while nothing changes")
    stop(pattern)
    check(randr("--output", S, "--custom-mode", "320x240@60Hz", "--output", M, "--custom-mode", "320x240@10Hz"), "a 10 Hz mirror of a 60 Hz source")
    animation = subprocess.Popen([CLIENT, "animate", S, "2"], stdout=subprocess.PIPE, text=True)
    time.sleep(0.5)
    shown = commits(M, 1.0)
    frames = int(animation.communicate(timeout=10)[0])
    check(80 <= frames <= 130, "does not slow the source down", f"{frames} frames in 2 s")
    check(5 <= shown <= 12, "and shows about 10 pictures a second", f"{shown}")
    check(randr("--output", S, "--custom-mode", "800x600", "--output", M, "--custom-mode", "640x480"), "normal modes")
    pattern, _ = client("pattern", S)
    expect_mirror((800, 600), "the pattern is back")

    # ---------------------------------------------------------------- refusals
    refuse(f"mirror-output {M} {M}", "A display cannot mirror itself.", "itself")
    refuse(f"mirror-output {S} {M}", "That display mirrors this one.", "a loop")
    refuse(f"mirror-output {M} DP-77", "No such output.", "an unknown source")
    refuse(f"mirror-output DP-77 {S}", "No such output.", "an unknown output")
    refuse(f"mirror-output {M}", "Invalid mirror request.", "half a request")
    check(mirrors() == {M: (S, True)}, "leave the mirror as it is", str(mirrors()))
    key("F1")
    expect_outputs([S, "DP-9"], "a third output is a screen of its own")
    refuse(f"mirror-output DP-9 {M}", "That display is a mirror itself.", "a chain")

    # ------------------------------------------------------- source and mirror
    accept(f"mirror-output {S} DP-9", "the source becomes a mirror itself")
    expect_outputs([M, "DP-9"], "so its mirror is a screen again")
    check(mirrors() == {M: (S, False), S: ("DP-9", True)}, "and waits", str(mirrors()))
    refuse(f"mirror-output DP-9 {M}", "That display mirrors this one.", "a loop of three")
    accept(f"mirror-output {S} off", "the source is a screen again")
    expect_outputs([S, "DP-9"], "and the mirror a mirror")
    stop(pattern)
    pattern, _ = client("pattern", S)
    expect_mirror((800, 600), "with its picture")
    subprocess.run([WC, "--reconfigure"], check=True, timeout=5)
    time.sleep(0.5)
    expect_outputs([S, "DP-9"], "a reconfigure changes nothing")
    expect_mirror((800, 600), "the picture is still there")

    # -------------------------------------------------------------------- sleep
    subprocess.run(["wlopm", "--off", S], check=True, timeout=5)
    check(until(lambda: picture(S) is None and picture(M) is None), "the mirror goes to sleep with the source")
    check(picture("DP-9") is not None, "the third output does not")
    expect_outputs([S, "DP-9"], "the mirror is still a mirror")
    subprocess.run(["wlopm", "--on", S], check=True, timeout=5)
    expect_mirror((800, 600), "and wakes with it")

    # --------------------------------------------------------------------- lock
    lock, line = client("lock")
    check(line == "locked 2", "the lock screen covers the source and the third output", line)
    expect_mirror((800, 600), "the mirror shows the source's lock screen", colours=(YELLOW,) * 4)
    image = picture(M)
    left = {tuple(image[2][i:i + 3]) for i in range(0, len(image[2]), 3)} & {RED, GREEN, BLUE, WHITE}
    check(not left, "and nothing of the session", str(left))
    accept(f"mirror-output {M} off", "no mirror any more, while locked")
    expect_outputs([S, M, "DP-9"], "it is a screen")
    check(until(lambda: wrong(picture(M), (640, 480), colours=(YELLOW,) * 4) == ""), "with a lock screen of its own",
          wrong(picture(M), (640, 480), colours=(YELLOW,) * 4))
    accept(f"mirror-output {M} {S}", "a mirror again, while locked")
    expect_mirror((800, 600), "shows the lock screen", colours=(YELLOW,) * 4)
    refuse("windows-of-others", "The session is locked.", "other requests are refused")
    lock.stdin.write("\n")
    lock.stdin.flush()
    lock.wait(5)
    expect_mirror((800, 600), "unlocked: the pattern")

    # ------------------------------------------------------------- plug, unplug
    accept(f"mirror-output {M} DP-9", "the mirror moves to the third output")
    check(randr("--output", "DP-9", "--custom-mode", "500x500"), "which is 500x500")
    other, _ = client("pattern", "DP-9")
    expect_mirror((500, 500), "and shows its picture")
    key("F2")
    expect_outputs([S, M], "the source is unplugged: the mirror is a screen")
    check(mirrors() == {M: ("DP-9", False)}, "and waits for it", str(mirrors()))
    stop(other)
    key("F1")
    expect_outputs([S, "DP-9"], "the source is back: a mirror again")
    check(mirrors() == {M: ("DP-9", True)}, "as reported", str(mirrors()))
    check(randr("--output", "DP-9", "--off"), "the source is turned off")
    expect_outputs([S, M], "the mirror is a screen")
    check(randr("--output", "DP-9", "--on"), "and on again")
    expect_outputs([S, "DP-9"], "the mirror is a mirror")
    check(randr("--output", M, "--off"), "the mirror is turned off")
    check(until(lambda: picture(M) is None), "and shows nothing")
    expect_outputs([S, "DP-9"], "nothing else changes")
    check(randr("--output", M, "--on"), "and on")
    expect_outputs([S, "DP-9"], "it is a mirror, not a screen")
    check(until(lambda: picture(M) is not None), "that is on")

    key("F5")
    check(until(lambda: M not in heads()), "the mirror is unplugged")
    check(mirrors() == {M: ("DP-9", False)}, "and remembered", str(mirrors()))

    # One screen stays on
    key("F4")
    check(until(lambda: "REFUSED" in heads()), "an output that cannot be turned on")
    ask(f"mirror-output REFUSED {S}")
    expect_outputs([S, "DP-9"], "is no mirror and no screen")
    accept(f"mirror-output {S} DP-9", "only a source and its mirror")
    expect_outputs(["DP-9"], "one screen")
    key("F2")
    expect_outputs([S], "the source is unplugged: the mirror is the screen that stays on")
    check(heads()[S]["enabled"], "and it is on")

    for process in (pattern, parked, keyboard):
        stop(process)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
