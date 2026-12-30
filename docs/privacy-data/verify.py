"""Recompute privacy trial summaries offline using only the Python standard library."""

import csv
import math
import re
from collections import defaultdict
from pathlib import Path
from statistics import median


ROOT = Path(__file__).resolve().parent
MODES = ("baseline", "privacy-wg", "privacy-h3")
CALLS = [("regular", 1100), ("limited", 1100), ("limited", 720)]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def convert(value):
    if not value:
        return None
    if value.isdigit():
        return int(value)
    try:
        number = float(value)
    except ValueError:
        return value
    require(math.isfinite(number) and number >= 0, "Unexpected measurement")
    return number


def read(name):
    with (ROOT / (name + ".csv")).open(encoding="utf-8", newline="") as rows:
        return [{k: convert(v) for k, v in row.items()} for row in csv.DictReader(rows)]


def summary(values):
    values = list(values)
    return f"{median(values):.3f} [{min(values):.3f}, {max(values):.3f}]"


def grouped(rows, keys):
    groups = defaultdict(list)
    for row in rows:
        groups[tuple(row[k] for k in keys)].append(row)
    return groups


def check_rounds(rows, n):
    require(sorted(r["round"] for r in rows) == list(range(1, n + 1)), "Missing or repeated round")


def calls(rows):
    groups = grouped(rows, ("condition", "bitrate", "mode"))
    expected = {(c, b, m) for c, b in CALLS for m in MODES}
    require(set(groups) == expected, "Unexpected call groups")
    for rate in (720, 1100):
        for leg in ("up", "down"):
            hashes = {r[leg + "_hash"] for r in rows if r["bitrate"] == rate}
            require(len(hashes) == 1 and re.fullmatch("[0-9a-f]{64}", hashes.pop()),
                    "Media digests differ")
    for (condition, rate, mode), batch in groups.items():
        check_rounds(batch, 6)
        for r in batch:
            require(r["visible"] == int(mode == "baseline"), "Connection visibility changed")
            require(min(r[k] for k in ("tx", "rx", "setup", "cold_ms", "rtc_ms")) > 0,
                    "Missing setup or transfer")
        print(condition, rate, mode, "calls", len(batch))
        for metric in ("cold_ms", "rtc_ms", "cpu_ms", "setup"):
            print(" ", metric, summary(r[metric] for r in batch))
        base = groups[condition, rate, "baseline"]
        for fields in (("tx", "rx"), ("setup", "tx", "rx")):
            values = [sum(r[k] for k in fields) for r in batch]
            reference = median(sum(r[k] for k in fields) for r in base)
            delta = 100 * (median(values) / reference - 1)
            print(" ", "+".join(fields), "bytes", summary(values), f"change {delta:+.4f}%")
        for leg in ("up", "down"):
            for kind, nframes in (("audio", 500), ("video", 300)):
                prefix = leg + "_" + kind + "_"
                for r in batch:
                    require(min(r[leg + k] for k in ("_reports", "_bytes", "_received")) > 0,
                            "Missing RTCP or media")
                    require(r[prefix + "frames"] == nframes, "Incorrect duration")
                    require(r[prefix + "sent"] == r[prefix + "confirmed"] + r[prefix + "missing"],
                            "RTP counts disagree")
                    require(r[prefix + "p50_ms"] <= r[prefix + "p95_ms"] <= r[prefix + "p99_ms"],
                            "Unexpected percentile order")
                    require(r[prefix + "incomplete"] <= r[prefix + "missing"] and
                            r[prefix + "incomplete"] + r[prefix + "late"] <= nframes,
                            "Frame counts disagree")
                total = sum(r[prefix + "sent"] for r in batch)
                missing = sum(r[prefix + "missing"] for r in batch)
                bad = sum(r[prefix + "incomplete"] + r[prefix + "late"] for r in batch)
                frames = len(batch) * nframes
                print(" ", leg, kind, f"missing {missing}/{total}, missed deadline {bad}/{frames}",
                      f"({100 * bad / frames:.3f}%)", "p95, jitter p95, frame p95 ms",
                      *[summary(r[prefix + k] for r in batch)
                        for k in ("p95_ms", "jitter95_ms", "frame95_ms")])


def datagrams(rows, preview):
    groups = grouped(rows, ("series", "platform", "condition", "workload", "mode"))
    series = "preview" if preview else "v1"
    expected = {(series, platform, condition, w, m): 6
                for platform, condition in (("linux", "steady"), ("linux", "limited"),
                                            ("macOS", "loopback"))
                for w in ("voice", "video") for m in MODES}
    if not preview:
        for condition in ("steady", "limited"):
            for m in MODES[:2]:
                expected[("voice_repeat", "linux", condition, "voice", m)] = 12
        expected[("h3_diagnostic", "linux", "steady", "video", "privacy-h3")] = 18
    require(set(groups) == set(expected), "Unexpected UDP groups")
    for key, batch in groups.items():
        check_rounds(batch, expected[key])
        label, platform, _, work, _ = key
        size = 120 if work == "voice" else 1100
        count = 500 if label == "voice_repeat" else (250 if size == 120 else 1000)
        for r in batch:
            require(r["sent"] == r["received"] + r["lost"] == count, "Echo counts disagree")
            require(r["bytes"] == size * r["received"] and r["late"] <= r["received"],
                    "Echo bytes or late count disagree")
            if platform == "linux":
                require(r["up_lost"] <= r["lost"] and r["up_lost"] + r["up_late"] <= count,
                        "Uplink counts disagree")
                require(min(r["tx"], r["rx"], r["setup_bytes"]) > 0, "Missing link accounting")
        lost = sum(r["lost"] for r in batch)
        late = sum(r["late"] for r in batch)
        print(*key, "sent", len(batch) * count, "echo lost", lost, "echo late", late)
        metrics = ["cold_ms", "rtt50_ms", "rtt95_ms", "jitter95_ms"]
        if platform == "linux":
            metrics.extend(("up50", "up95", "up_jitter95", "setup_bytes"))
            print("  up lost", sum(r["up_lost"] for r in batch), "up late",
                  sum(r["up_late"] for r in batch), "link bytes",
                  summary(r["tx"] + r["rx"] for r in batch))
        for metric in metrics:
            print(" ", metric, summary(r[metric] for r in batch))


def idle(rows):
    require([r["seconds"] for r in rows] == [15, 60, 95, 125, 155, 195], "Unexpected idle times")
    for m in MODES:
        for unit in ("packets", "bytes"):
            values = [r[m.replace("-", "_") + "_" + unit] for r in rows]
            require(values == sorted(values), "Non-monotone counters")
            print(m, "idle cumulative", unit, values)


def lifecycle(rows):
    expected = {(m, sec) for m in MODES for sec in (4, 190)}
    require(len(rows) == len(expected) and {(r["mode"], r["seconds"]) for r in rows} == expected,
            "Missing or repeated sustained trial")
    for r in rows:
        require(r["confirmed"] + r["missing"] == r["sent"] == 50 * r["seconds"],
                "Inconsistent sustained transfer count")
        require(0 <= r["first"] <= r["last"] < r["sent"], "Invalid sequence bounds")
        if r["mode"] != "privacy-h3" and r["seconds"] == 190:
            require(r["handshake_gap_s"] > 0, "No observed WireGuard handshake renewal")
        if r["mode"] != "baseline":
            require(r["stopped_sent"] == 40 and r["stopped_delivered"] == 0
                    and r["direct"] == r["backend"] == 0 and r["fresh_after_restart"] == 1,
                    "Service or routing check failed")
        print(r["mode"], r["seconds"], "s, confirmed", r["confirmed"], "of", r["sent"])


def recovery(rows):
    expected = {(build, duration, mode) for mode in MODES[1:]
                for build, duration in (("before", 4), ("delivery", 4), ("delivery", 190))}
    actual = {(r["build"], r["seconds"], r["mode"]) for r in rows}
    require(len(rows) == len(expected) and actual == expected, "Unexpected restart trials")
    for r in rows:
        require(r["stopped_received"] == 0 and r["stopped_sent"] == 40, "Outage delivery")
        require(r["fresh_received"] + r["timeout"] == r["fresh_sent"] == 1,
                "Invalid restart count")
        if r["build"] == "delivery":
            require(r["fresh_received"] == 1, "No fresh response after restart")
        print(r["build"], r["seconds"], r["mode"], "timeouts after restart", r["timeout"])


def expiry(rows):
    expected = {(role, m, direction) for role in ("client", "server")
                for m in MODES[1:] for direction in ("up", "down")}
    actual = {(r["role"], r["mode"], r["direction"]) for r in rows}
    require(len(rows) == len(expected) and actual == expected, "Missing or repeated expiry test")
    for r in rows:
        require(r["before"] + r["after"] == 1000 and r["before"] > 0 and r["after"] > 0,
                "Invalid expiry send window")
        require(0 <= r["drain"] <= r["received_pre"] <= r["before"] and r["received_pre"] > 0,
                "Invalid pre-expiry totals")
        require(r["received_post"] == 0, "Observed delivery of a post-expiry message")
        print(r["role"], r["mode"], r["direction"], "sent after expiry", r["after"],
              "delivered", r["received_post"], "in flight at deadline", r["drain"])


if __name__ == "__main__":
    print("Delivery build")
    calls(read("calls"))
    datagrams(read("udp"), True)
    idle(read("idle"))
    lifecycle(read("endurance"))
    recovery(read("recovery"))
    expiry(read("expiry"))
    print("Before the CONNECT-UDP recovery fix")
    calls(read("previous/calls"))
    datagrams(read("previous/udp"), True)
    idle(read("previous/idle"))
    print("Initial trials and diagnostics")
    datagrams(read("preliminary"), False)
    print("All trial counts, media digests and aggregate counters checked.")
