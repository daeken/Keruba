"""Replay the idle regression and the interleaved vblank/copy events."""
import re
from pathlib import Path

BASE = Path(__file__).resolve().parent
PERIOD_NS = 16_683_413


def read(name):
    return (BASE / (name + ".txt")).read_text()


def pairs(regex, log):
    return [tuple(map(int, m)) for m in re.findall(regex, log, re.M)]


def elapsed_ns(sec, usec):
    return sec * 1_000_000_000 + usec * 1_000


def check():
    for boot in ("board-92", "board-93"):
        log = read(boot)
        assert "vbl=0" in log and "modetest=0" in log and " 1920x1080 59.94 " in log
        rates = [float(s) for s in re.findall(r"^freq: ([\d.]+)Hz$", log, re.M)]
        assert len(rates) == 7 and all(59 < f < 61 for f in rates)
        print(boot, "vbltest", min(rates), "to", max(rates), "Hz")

    events = pairs(r"event sequence=(\d+) monotonic_ns=(\d+)", read("board-92"))
    (a, start), (b, stop) = events[1:3]
    assert b - a == 45 and round((stop - start) / PERIOD_NS) == 2672
    print("original gap", b-a, "frames recorded in", (stop-start)/1e9, "s")

    idle = read("idle")
    [(frames, ns, expected)] = pairs(r"idle frames=(\d+) elapsed_ns=(\d+) expected=(\d+)", idle)
    assert "kms-vblank ok" in idle and ns >= 50_000_000_000
    assert frames == expected == round(ns / PERIOD_NS)
    print("fixed gap", frames, "frames recorded in", ns/1e9, "s")

    log = read("paced")
    edges = pairs(r"^pass=(\d+) stage=(\d+) vblank=(\d+) edge=(\d+)\.(\d{6})$", log)
    flips = pairs(r"^pass=(\d+) flip=(\d+) fb=\d+ sequence=(\d+) event=(\d+)\.(\d{6})$", log)
    assert len(edges) == len(flips) == 240 and log.endswith("kms-demo ok\n")
    before = time = last = 0
    for i, (edge, flip) in enumerate(zip(edges, flips)):
        assert edge[:2] == flip[:2] == (i // 120 + 1, i % 120 + 1)
        assert flip[2] == i+1 and edge[2] > before
        observed, completed = elapsed_ns(*edge[3:]), elapsed_ns(*flip[3:])
        assert last < observed < completed
        if before:
            assert abs(observed - time - (edge[2] - before) * PERIOD_NS) < 100_000
        before, time, last = edge[2], observed, completed
    print(len(edges), "ordered refresh and copy pairs")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Please run with assertions enabled")
    check()
