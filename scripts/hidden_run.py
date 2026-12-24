"""Run gridspace on a private Windows desktop and measure it.

Nothing appears on the real screen and no input is sent to it: the app is
started on a separate desktop object (hdesk.py),
uses its own --exec / --shot / --dump flags to type commands and save a
screenshot, and exits by itself. This script samples memory/CPU while it runs.

    python scripts/hidden_run.py <label> [gridspace args...]

Writes out/<label>.png, out/<label>.txt (pane text) and prints a summary.
"""
import os
import sys
import time

import hdesk
import psutil

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)

EXE = os.environ.get("GRIDSPACE_EXE") or os.path.join(ROOT, "target", "release", "gridspace.exe")
DESKTOP = "GSDESK"


def quote(a):
    return '"%s"' % a.replace('"', '\\"') if (" " in a or '"' in a) else a


def main():
    label = sys.argv[1]
    extra = sys.argv[2:]
    out = os.path.join(ROOT, "out")
    os.makedirs(out, exist_ok=True)
    shot = os.path.join(out, label + ".png")
    dump = os.path.join(out, label + ".txt")
    for p in (shot, dump):
        if os.path.exists(p):
            os.remove(p)
    if "--shot" not in extra:
        extra += ["--shot", shot, "--dump", dump]
    cmd = " ".join([quote(EXE)] + [quote(a) for a in extra])

    t0 = time.time()
    pid = hdesk.launch(cmd, DESKTOP, cwd=ROOT)
    proc = psutil.Process(pid)
    peak_ws = peak_priv = 0
    samples = []
    while True:
        try:
            if not proc.is_running() or proc.status() == psutil.STATUS_ZOMBIE:
                break
            mi = proc.memory_info()
            cpu = proc.cpu_times()
            kids = proc.children(recursive=True)
        except psutil.NoSuchProcess:
            break
        peak_ws = max(peak_ws, mi.rss)
        peak_priv = max(peak_priv, mi.private)
        samples.append((time.time() - t0, mi.rss, mi.private, cpu.user + cpu.system, len(kids)))
        if time.time() - t0 > 180:
            print("TIMEOUT, killing", pid)
            proc.kill()
            break
        time.sleep(0.5)
    wall = time.time() - t0

    mb = 1024 * 1024
    print("label      :", label)
    print("wall       : %.1f s" % wall)
    print("peak WS    : %.0f MB   peak private: %.0f MB  (gridspace.exe only)" % (peak_ws / mb, peak_priv / mb))
    if samples:
        last = samples[-1]
        print("final      : WS %.0f MB, private %.0f MB, CPU %.2f s, child processes %d"
              % (last[1] / mb, last[2] / mb, last[3], last[4]))
        # steady state: the sample just before the screenshot
        for t, ws, pv, c, k in samples[:: max(1, len(samples) // 8)]:
            print("  t=%5.1fs  WS %4.0f MB  private %4.0f MB  cpu %6.2f s  kids %d" % (t, ws / mb, pv / mb, c, k))
    # GRIDSPACE_CPU_WINDOW="5,17": gridspace.exe CPU use between those seconds.
    window = os.environ.get("GRIDSPACE_CPU_WINDOW")
    if window and samples:
        a, b = (float(v) for v in window.split(","))
        inside = [s for s in samples if a <= s[0] <= b]
        if len(inside) >= 2:
            t0_, c0 = inside[0][0], inside[0][3]
            t1_, c1 = inside[-1][0], inside[-1][3]
            print("cpu window : %.1f-%.1fs  %.1f%% of one core" % (t0_, t1_, 100.0 * (c1 - c0) / (t1_ - t0_)))
    print("png        :", shot if os.path.exists(shot) else "MISSING")
    print("dump       :", dump if os.path.exists(dump) else "MISSING")


if __name__ == "__main__":
    main()
