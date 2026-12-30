"""Recompute the transport, call and DNS controls without starting a network service."""

from collections import defaultdict
import csv
import hashlib
from itertools import product
from math import isfinite
from pathlib import Path
import re
from statistics import median

HERE = Path(__file__).resolve().parent
MODES = ("baseline", "fwp-wg", "fwp-h3")
QUEUES = ("8", "yield16", "32", "64")
CONDITIONS = (("regular", 1100), ("limited", 1100), ("limited", 720))


def number(name, value):
    if name in ("mode", "condition", "queue", "source_mtu", "test", "variant", "expired", "direction", "inner"):
        return value
    if name == "kernel_handshake_gap_s" and value == "n/a":
        return None
    if name.endswith("_hash"):
        assert re.fullmatch("[a-f0-9]{64}", value)
        return value
    x = float(value) if "." in value else int(value)
    assert isfinite(x) and x >= 0
    return x


def read(name):
    if not __debug__:
        raise RuntimeError("Run the verifier without -O.")
    with (HERE / (name+".csv")).open(newline="") as file:
        return [{k: number(k, v) for k, v in row.items()} for row in csv.DictReader(file)]


def batches(rows, keys, expected, size):
    groups = defaultdict(list)
    for r in rows:
        group = tuple(r[k] for k in keys)
        groups[group].append(r)
    assert set(groups) == set(expected)
    for group, records in groups.items():
        assert sorted(r["round"] for r in records) == list(range(1, size+1)), group
    return groups


def summary(records, column):
    xs = [r[column] for r in records]
    return f"{median(xs):.3f} ({min(xs):.3f}, {max(xs):.3f})"


def check_queues():
    rows = read("queues")
    normal = [r for r in rows if r["source_mtu"] == "default"]
    small = [r for r in rows if r["source_mtu"] == "small"]
    assert len(rows) == len(normal)+len(small) == 30
    for row in rows:
        assert row["objects"] == 43 and row["sent"] == row["gateway"]
        assert row["still"] <= row["pressure"] <= row["gateway"]
        assert row["oversize"] <= row["gateway"] and min(row["up"], row["down"], row["complete_ms"]) > 0
    for batch, options, n in ((normal, QUEUES, 7), (small, ("8", "64"), 1)):
        groups = batches(batch, ("queue",), product(options), n)
        for (q,), rs in groups.items():
            print(rs[0]["source_mtu"], q, len(rs), "runs, ms", summary(rs, "complete_ms"),
                  "pressure / after yield / oversized",
                  *(sum(r[k] for r in rs) for k in ("pressure", "still", "oversize")))


def call_groups(queue_test):
    if queue_test:
        records = read("queue-calls")
        groups = batches(records, ("condition", "queue"), product(("down1500", "down900"), QUEUES), 4)
    else:
        records = read("calls")
        expected = [(*pair, mode) for pair in CONDITIONS for mode in MODES]
        groups = batches(records, ("condition", "bitrate", "mode"), expected, 6)
    for r in records:
        assert r["visible"] == int(r["mode"] == "baseline")
        assert min(r[k] for k in ("cold_ms", "rtc_ms", "setup", "tx", "rx")) > 0
        if queue_test:
            assert (r["mode"], r["bitrate"]) == ("fwp-h3", 1100)
            assert r["still"] <= r["pressure"] <= r["gateway"]
        for leg in ("up_", "down_"):
            assert min(r[leg + k] for k in ("reports", "bytes", "received")) > 0
            for track, frames in (("audio_", 500), ("video_", 300)):
                prefix = leg + track
                assert r[prefix + "frames"] == frames
                assert r[prefix + "confirmed"] + r[prefix + "missing"] == r[prefix + "sent"]
                assert r[prefix + "p50_ms"] <= r[prefix + "p95_ms"] <= r[prefix + "p99_ms"]
                assert r[prefix + "incomplete"] <= r[prefix + "missing"]
                assert r[prefix + "incomplete"] + r[prefix + "late"] <= frames
    return groups


def history(current):
    path = HERE.parent / "privacy-data" / "calls.csv"
    assert hashlib.sha256(path.read_bytes()).hexdigest() == (
        "4199e7445b9cd57c771b3dcbc97b695208dd59031a18a391158b3ba74eb0fa0e"
    )
    with path.open(newline="") as file:
        rows = [{k: number(k, value) for k, value in row.items()} for row in csv.DictReader(file)]
    for r in rows:
        r["mode"] = r["mode"].replace("privacy-", "fwp-")
    groups = batches(rows, ("condition", "bitrate", "mode"), current.keys(), 6)
    for key, records in groups.items():
        for part in ("up_", "down_"):
            for field in ("hash", "audio_sent", "video_sent"):
                assert len({r[part+field] for r in records + current[key]}) == 1
        print("Historical", *key, "uplink audio P95 ms", summary(records, "up_audio_p95_ms"),
              "missing", sum(r["up_audio_missing"] for r in records))
    return groups


def check_calls():
    calls = call_groups(False)
    history(calls)
    queues = call_groups(True)
    for rate in (720, 1100):
        for leg in ("up", "down"):
            digests = {r[leg+"_hash"] for rs in [*calls.values(), *queues.values()]
                       for r in rs if r["bitrate"] == rate}
            assert len(digests) == 1
    for key, rs in [*calls.items(), *queues.items()]:
        for r in rs:
            r["ip_bytes"] = r["tx"] + r["rx"]
        print(*key, len(rs), "calls, first UDP ms", summary(rs, "cold_ms"),
              "RTC ms", summary(rs, "rtc_ms"), "link bytes", summary(rs, "ip_bytes"),
              "preparation bytes", summary(rs, "setup"))
        if len(key) == 2:
            print("  queue pressure", sum(r["pressure"] for r in rs))
        for leg in ("up_", "down_"):
            audio, video = leg+"audio_", leg+"video_"
            missing = sum(r[audio+"missing"] for r in rs)
            sent = sum(r[audio+"sent"] for r in rs)
            late = sum(r[video+"late"]+r[video+"incomplete"] for r in rs)
            print(" ", leg[:-1], "audio missing", f"{missing}/{sent}",
                  "p95 ms", summary(rs, audio+"p95_ms"), "jitter p95 ms", summary(rs, audio+"jitter95_ms"),
                  "audio incomplete or late", sum(r[audio+"incomplete"] + r[audio+"late"] for r in rs),
                  "video missing", sum(r[video+"missing"] for r in rs), "/", sum(r[video+"sent"] for r in rs),
                  "video incomplete or late", f"{late}/{len(rs)*300}",
                  "video frame p95 ms", summary(rs, video+"frame95_ms"),
                  "first by RTX", sum(r[leg+"rtx_first"] for r in rs))


def check_expiry():
    rows = read("expiry")
    assert len(rows) == 8
    assert {(r["expired"], r["mode"], r["direction"]) for r in rows} == set(
        product(("device", "gateway"), MODES[1:], ("up", "down"))
    )
    for r in rows:
        assert 0 < r["delivered_before_origin"] <= r["before"] == 600
        assert r["delivered_after_origin"] == 0 and r["after"] == 400
        assert r["drain"] <= r["delivered_before_origin"]
    print("Expiry, delivered from new sends 0 /", sum(r["after"] for r in rows),
          "previously sent and drained", sum(r["drain"] for r in rows))


def check_lifecycle():
    active, idle = read("active"), read("idle")
    assert len(active) == len(MODES) and {r["mode"] for r in active} == set(MODES)
    assert len(idle) == 14 * len(MODES)
    for r in active:
        mode = r["mode"]
        assert r["seconds"] == 190 and r["sent"] == r["seconds"] * 50
        assert r["confirmed"] + r["missing"] == r["sent"] and r["confirmed"] >= 0.99 * r["sent"]
        assert r["first"] < 5 and r["sent"] - 5 <= r["last"] < r["sent"]
        gap = r["kernel_handshake_gap_s"]
        if mode == "fwp-h3":
            assert gap is None
        else:
            assert gap is not None and gap > 50
        assert r["wake_ms"] > 0
        windows = [w for w in idle if w["mode"] == mode]
        assert sorted(w["interval"] for w in windows) == list(range(1, 15))
        for w in windows:
            assert w["seconds"] == 15
            for direction in ("up", "down"):
                packets, size = w[direction + "_packets"], w[direction + "_bytes"]
                assert (packets == 0) == (size == 0) and size >= packets * 20
        print(mode, "active echoes", r["confirmed"], "/", r["sent"], "kernel handshake gap", gap,
              "idle 210 s, up and down bytes", *(sum(w[k] for w in windows) for k in ("up_bytes", "down_bytes")),
              "new UDP association after idle, first echo ms", r["wake_ms"])


def check_dns():
    records = read("dns")
    groups = batches(records, ("variant", "mode"), product(("single", "fwp"), ("strict", "classic")), 7)
    assert all({r["position"] for r in records if r["round"] == i and r["variant"] == v} == {1, 2}
               for v in ("single", "fwp") for i in range(1, 8))
    for key, rs in groups.items():
        print(*key, len(rs), "runs")
        for r in rs:
            r["bytes"] = r["up"] + r["down"]
        for column in ("cold_ms", "miss_ms", "warm_ms", "repeat_ms", "cached_ms", "bytes"):
            print(" ", column, summary(rs, column))
    rows = read("dns-checks")
    expected = {"checks": (6, 6, 5), "expiry": (1, 0, 0), "strictfw": (2, 3, 5),
                "slow": (1, 1, 1), "active": (1, 1, 1), "delayed": (1, 1, 0), "health": (5, 12, 10)}
    assert len(rows) == len(expected) and {r["test"] for r in rows} == set(expected)
    for r in rows:
        assert (r["clients"], r["dns853"], r["delivered"]) == expected[r["test"]]
        assert r["delivered"] == r["target"] and r["tcp53"] == r["udp53"] == 0
        assert r["tls"] <= r["hello"] and r["tls"] <= r["dns853"]
        if r["test"] in ("delayed", "active", "slow", "strictfw"):
            assert r["hello"] == r["tls"] == 1
        if r["test"] == "expiry":
            assert r["hello"] == 1 and r["tls"] == 0
    print("DNS controls", len(rows), "groups, zero plaintext requests")


def check_web():
    rows = read("dns-web")
    groups = batches(rows, ("mode",), product(("strict", "classic")), 7)
    for key, rs in groups.items():
        for r in rs:
            assert r["hits"] == 43 and min(r["body"], r["cold_ms"], r["warm_ms"], r["up"], r["down"]) > 0
            r["total"] = r["cold_ms"] + r["warm_ms"]
            r["bytes"] = r["up"] + r["down"]
        print("WG HTTP/2", *key, "ms then bytes",
              *(summary(rs, field) for field in ("cold_ms", "warm_ms", "total", "bytes")))
    pairs = defaultdict(dict)
    for r in rows:
        pairs[r["round"]][r["mode"]] = r
    for pair in pairs.values():
        assert pair["strict"]["body"] == pair["classic"]["body"]
    for column in ("cold_ms", "warm_ms", "total", "bytes"):
        diffs = []
        for pair in pairs.values():
            base, new = pair["classic"][column], pair["strict"][column]
            diffs.append({"abs": new-base, "pct": 100*(new/base-1)})
        print("  paired strict vs classic", column, summary(diffs, "abs"), "%", summary(diffs, "pct"))


def wg_web_groups(name):
    records = read(name)
    expected = product(("h2", "h3"), ("baseline", "fwp-wg"))
    groups = batches(records, ("inner", "mode"), expected, 7)
    bodies = defaultdict(int)
    with (HERE / "browser.csv").open(newline="") as file:
        for r in csv.DictReader(file):
            if (r["sample"], r["browser"], r["inner"], r["route"]) == ("archive", "Safari", "h2", "direct-A"):
                bodies[int(r["trial"])] += int(r["body"])
    for r in records:
        assert r["tasks"] == 16 and r["hits"] == 43 and r["body"] == bodies[r["round"]]
        assert r["connects"] == (2 if r["mode"] == "fwp-wg" else 1)
        assert min(r[k] for k in ("cold_ms", "warm_ms", "up", "down", "cold_bytes", "warm_bytes")) > 0
        r["bytes"] = r["up"] + r["down"]
        r["total_ms"] = r["cold_ms"] + r["warm_ms"]
        assert r["bytes"] >= r["cold_bytes"] + r["warm_bytes"] >= r["body"]
    return {key: sorted(rs, key=lambda r: r["round"]) for key, rs in groups.items()}


def check_wg_web():
    first, reverse = wg_web_groups("wg-web"), wg_web_groups("wg-repeat")
    metrics = ("cold_ms", "warm_ms", "total_ms", "cold_bytes", "warm_bytes", "bytes")
    average = {
        key: [{k: (a[k] + b[k]) / 2 for k in metrics} for a, b in zip(rs, reverse[key], strict=True)]
        for key, rs in first.items()
    }
    for name, groups in (("first", first), ("reverse", reverse), ("both", average)):
        for inner in ("h2", "h3"):
            plain, private = groups[inner, "baseline"], groups[inner, "fwp-wg"]
            for field in metrics:
                changes = [{"delta": b[field]-a[field], "percent": 100*(b[field]/a[field]-1)}
                           for a, b in zip(plain, private, strict=True)]
                print("WireGuard", name, inner, field, "native", summary(plain, field),
                      "fwp-wg", summary(private, field), "delta", summary(changes, "delta"),
                      "%", summary(changes, "percent"), "higher", sum(d["delta"] > 0 for d in changes))


def check_system():
    rows = read("dns-system")
    assert len(rows) == 4 and {r["mode"] for r in rows} == {"classic", "strict", "wrong", "expired"}
    for r in rows:
        if r["mode"] == "classic":
            assert r["dns853"] == r["tls"] == r["hello"] == 0
            assert r["udp53"] + r["tcp53"] == r["a"] + r["aaaa"] >= 3
        else:
            assert r["udp53"] == r["tcp53"] == 0 and r["hello"] > 0
        if r["mode"] in ("classic", "strict"):
            assert r["requests"] == 4 and r["target"] == r["delivered"] == 3
            if r["mode"] == "strict":
                assert r["tls"] and r["dns853"] == r["a"] + r["aaaa"] >= 3
        else:
            assert r["requests"] == 1 and r["tls"] == r["dns853"] == r["target"] == r["delivered"] == 0
        print("Gateway DNS", r["mode"], "ClientHello / TLS / encrypted queries / plain queries / delivered",
              r["hello"], r["tls"], r["dns853"], r["udp53"] + r["tcp53"], r["delivered"])


if __name__ == "__main__":
    check_queues()
    check_calls()
    check_expiry()
    check_lifecycle()
    check_dns()
    check_web()
    check_wg_web()
    check_system()
