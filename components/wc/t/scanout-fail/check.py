#!/usr/bin/python3 -I
"""Checks of run.sh: check.py <mirror-client> <directory of WLR_HEADLESS_DUMP>"""
import os, subprocess, sys, time
CLIENT, SHOWN = sys.argv[1:3]
OUT = "HEADLESS-2"

def centre():
    try:
        with open(f"{SHOWN}/{OUT}.ppm", "rb") as f:
            data = f.read()
    except OSError:
        return None
    parts = data.split(b"\n", 3)
    w, h = map(int, parts[1].split())
    px = parts[3]
    i = ((h // 2) * w + w // 2) * 3
    return tuple(px[i:i + 3])

SECONDS = float(os.environ.get("SF_SECONDS", "3"))
anim = subprocess.Popen([CLIENT, "animate", OUT, str(SECONDS)], stdout=subprocess.PIPE, text=True)
time.sleep(0.7)
seen = []
end = time.monotonic() + SECONDS - 1.5
while time.monotonic() < end:
    seen.append(centre())
    time.sleep(0.01)
frames = int(anim.communicate(timeout=10)[0])
greys = {c for c in seen if c in ((128, 128, 128), (64, 64, 64))}
changes = sum(1 for a, b in zip(seen, seen[1:]) if a != b)
print(f"client frames in {SECONDS:g} s: {frames}; shown colours: {sorted(set(map(str, seen)))}; changes: {changes}")
ok = len(greys) == 2 and changes >= 20
print(("ok: " if ok else "FAIL: ") + "the output keeps showing the client's new frames")
sys.exit(0 if ok else 1)
