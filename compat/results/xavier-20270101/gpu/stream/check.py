"""Replay the on-board event chronology and compare the HDMI picture digests."""
import gzip
import hashlib
from pathlib import Path
import re
import statistics

HERE = Path(__file__).resolve().parent


def flips(file, count, previous):
    log = (HERE / file).read_text()
    assert log.endswith("kms-demo ok\n")
    records = re.findall(
        r"^pass=(\d) flip=(\d+) fb=(\d+) sequence=(\d+) event=(\d+)\.(\d{6})$",
        log, re.M
    )
    assert len(records) == 2 * count
    times = []
    for index, record in enumerate(records):
        run, stage, fb, sequence, sec, us = map(int, record)
        assert (run, stage) == (index // count + 1, index % count + 1)
        assert sequence == previous + index + 1
        if stage > 1:
            assert fb != int(records[index-1][2])
        if stage > 2:
            assert fb == int(records[index-2][2])
        times.append(sec * 1_000_000 + us)
    assert all(a < b for a, b in zip(times, times[1:]))
    print(file, "elapsed between first and last event", (times[-1] - times[0]) / 1e6, "s")
    for i in (0, count):
        run = i // count + 1
        assert f"pass={run} restored=active\npass={run} closed=ok\n" in log
        delta = [times[k] - times[k-1] for k in range(i+1, i+count)]
        print(f"  pass {run}  {1e6/statistics.mean(delta):.2f} events/s  "
              f"median {statistics.median(delta):.0f} us")


def streams(log):
    jobs = []
    active = False
    for line in log.splitlines():
        if " stream open " in line:
            assert not active
            active = True
            seed = int(line.split("seed=")[1], 16)
            assert seed & 1
            seen = []
        elif " stream completed=" in line:
            n, get, put, token = re.search(
                r"completed=(\d+) GET/PUT/fence=Some\(\[([a-f\d]+), ([a-f\d]+), ([a-f\d]+)\]\)", line
            ).groups()
            n = int(n)
            assert active and int(get, 16) == int(put, 16) == n % 128
            assert int(token, 16) == seed ^ (2*((n-1) % 128))
            seen.append(n)
        elif " stream closed=" in line:
            n, token = re.search(r"closed=(\d+) fence=(0x[a-f\d]+) data_and_guards=true$", line).groups()
            n = int(n)
            assert active and seen == [1, *range(128, n+1, 128)]
            assert int(token, 16) == seed ^ (2*((n-1) % 128))
            jobs.append(n)
            active = False
    assert not active and jobs == [121, 121, 261, 261, 2, 7, 7, 231]
    print(sum(jobs), "completed GPU copies across", len(jobs), "streams")


def captures(log):
    with gzip.open(HERE.parent / "kms" / "frames.y4m.gz", "rb") as stream:
        for i in range(7):
            header = stream.readline()
            assert header.startswith(b"YUV4MPEG2 ")
            frame = stream.read(6 + 3_110_400)
            assert frame.startswith(b"FRAME\n")
            digest = hashlib.sha256(header + frame).hexdigest()
            assert f"{digest}  stage{i}.y4m\n" in log
        assert stream.read() == b""
    print("seven identical HDMI frames")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Please run with assertions enabled")
    flips("fast-90.txt", 120, 0)
    flips("fast-91.txt", 120, 0)
    flips("reuse-91.txt", 260, 240)
    for number in (90, 91):
        board = (HERE / f"board-{number}.txt").read_text()
        stamps = list(map(int, re.search(r"VSYNC_ns=Some\(\[([0-9, ]+)\]\)", board)[1].split(", ")))
        assert [b-a for a, b in zip(stamps, stamps[1:])] == [16_683_424]*2
        assert "first blit checked_bytes=8294400 wrong_u64=0" in board
        assert "lifetime=0" in board and "Keruba power down" in board
    streams(board)
    captures(board)
