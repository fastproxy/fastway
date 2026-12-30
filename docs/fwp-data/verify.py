"""Verify the local browser experiment and recompute comparisons using only task aggregates."""

from bisect import bisect_right
from collections import defaultdict
import csv
from math import isfinite
from pathlib import Path
import random
from statistics import median

HERE = Path(__file__).resolve().parent
ARCHIVE = "archive"
LAB = "lab"
ORDER = "order-check"
DIRECT = ("direct-A", "direct-B")
FWP = ("fwp-wg", "fwp-h3")
CASES = ("cold", *(f"mix{i:02}" for i in range(15)))
METRICS = ("up", "down", "total", "span_ms", "head_ms", "tail_ms")
ROUTES = {
    (ARCHIVE, "Safari", "h2"): DIRECT,
    (ARCHIVE, "Chrome", "h2"): DIRECT,
    (ARCHIVE, "Chrome", "h3"): DIRECT,
    (LAB, "Chrome", "h2"): (*DIRECT, *FWP, "previous-h3"),
    (ORDER, "Chrome", "h2"): (*DIRECT, *FWP, "previous-h3"),
    (LAB, "Chrome", "h3"): (*DIRECT, *FWP, "previous-h3", "previous-wg-client"),
}


def expected(trial):
    rng = random.Random(18671 + trial * 113)
    rng.randbytes(rng.randrange(3072, 6145) * 8)
    cold = rng.randbytes(rng.randrange(4000, 16000))
    sizes = {"cold": (1, len(cold))}
    for i, name in enumerate(CASES[1:]):
        count = (1, 1, 2, 4, 6)[i % 5]
        sizes[name] = (count, sum(len(rng.randbytes(rng.randrange(1200, 36000))) for _ in range(count)))
    return sizes


def sequence(group, trial):
    browser_order = group[:3] == (ARCHIVE, "Chrome", "h2") or group[0] == ORDER
    rng = random.Random((328711 if browser_order else 328712) + trial * 101 + 40 * 13)
    order = list(CASES[1:])
    rng.shuffle(order)
    return ["cold", *order]


def load(where=HERE, rounds=7):
    if not __debug__:
        raise RuntimeError("Run the verifier without -O.")
    trials = range(1, rounds + 1)
    expected_groups = {(*group, route) for group, routes in ROUTES.items() for route in routes}
    tasks, sessions = defaultdict(dict), defaultdict(dict)
    orders = {(key, i): sequence(key, i) for key in expected_groups for i in range(1, 8)}
    sizes = {i: expected(i) for i in range(1, 8)}
    for filename in ("browser.csv", "sessions.csv"):
        with (where / filename).open(newline="") as file:
            for row in csv.DictReader(file):
                key = tuple(row[k] for k in ("sample", "browser", "inner", "route"))
                assert key in expected_groups, key
                i = int(row["trial"])
                assert i in (trials if key[0] != ARCHIVE else range(1, 8))
                connections = 2 if key[-1] in ("fwp-wg", "previous-wg-client") else 1
                up, down = int(row["up"]), int(row["down"])
                assert up > 0 and down > 0
                if filename == "browser.csv":
                    name = row["case"]
                    assert name in CASES and (i, name) not in tasks[key]
                    assert int(row["position"]) == orders[key, i].index(name) + 1
                    assert (int(row["objects"]), int(row["body"])) == sizes[i][name]
                    assert row["objects"] == row["hits"] and down >= int(row["body"])
                    assert int(row["sessions"]) == (connections if name == "cold" else 0)
                    span, duration = float(row["span_ms"]), float(row["complete_ms"])
                    tail, first = float(row["tail_ms"]), float(row["first_ms"])
                    assert all(isfinite(x) and x > 0 for x in (span, duration))
                    assert 0 <= tail <= span and 0 <= first <= duration
                    tasks[key][i, name] = dict(objects=int(row["objects"]), up=up, down=down,
                                               total=up+down, span_ms=span, head_ms=span-tail, tail_ms=tail,
                                               first_ms=first, ms=duration)
                else:
                    assert key[0] != ARCHIVE and i not in sessions[key]
                    assert int(row["connects"]) == connections
                    tasks_i = [tasks[key][i, name] for name in CASES]
                    for field in ("up", "down"):
                        assert int(row[field]) >= sum(task[field] for task in tasks_i)
                        if key[2] == "h2" and key[-1] in DIRECT:
                            assert all(not row[f"{field}_{k}"] for k in ("packets", "max_size", "pairs", "flips"))
                        else:
                            pairs = int(row[field + "_pairs"])
                            flips = int(row[field + "_flips"])
                            assert 0 <= flips <= pairs < int(row[field + "_packets"])
                            if connections == 2:
                                assert pairs == flips == 0
                            else:
                                assert pairs > 0
                            assert 0 < int(row[field + "_max_size"]) <= 8192
                    sessions[key][i] = row
    assert set(tasks) == expected_groups == set(sessions) | {key for key in tasks if key[0] == ARCHIVE}
    for key in tasks:
        assert len(tasks[key]) == len(CASES) * (7 if key[0] == ARCHIVE else rounds)
        if key[0] != ARCHIVE:
            assert set(sessions[key]) == set(trials)
    return tasks, sessions


def gap(a, b):
    a, b = sorted(a), sorted(b)
    assert len(a) == len(b) > 0
    return max(abs(bisect_right(a, x) - bisect_right(b, x)) for x in set(a + b)) / len(a)


def compare(sample, reference, rounds=7):
    indices = [(i, name) for i in range(1, rounds+1) for name in CASES[1:]]
    result = {}
    for field in METRICS:
        def distance(exclude):
            rows = [idx for idx in indices if idx[0] != exclude]
            return gap([sample[idx][field] for idx in rows], [reference[idx][field] for idx in rows])

        omitted = [distance(i) for i in range(1, rounds+1)]
        result[field] = (distance(None), min(omitted), max(omitted))
    return result


def per_run(tasks, sessions, key):
    for i, session in sorted(sessions[key].items()):
        sample = tasks[key]
        warm = [sample[i, name] for name in CASES[1:]]
        steady = sum(r["ms"] for r in warm)
        first = sample[i, "cold"]
        yield dict(cold=first["ms"], warm=steady, ms=steady+first["ms"], cold_bytes=first["total"],
                   bytes=int(session["up"])+int(session["down"]),
                   warm_bytes=sum(r["total"] for r in warm), up=int(session["up"]), down=int(session["down"]))


def spread(values):
    return median(values), min(values), max(values)


def formatted(values):
    return " ".join(f"{x:.3f}" for x in spread(list(values)))


def report(tasks, sessions):
    print("Values with a range show median, minimum and maximum across launches.")
    print("D uses all warm tasks. Its range omits one paired launch at a time.")
    for key in sorted(tasks):
        cohort, browser, inner, route = key
        sample = tasks[key]
        warm = [r for (_, name), r in sample.items() if name != "cold"]
        print(*key, len(warm), "warm tasks")
        warm_fields = (*METRICS, "first_ms", "ms")
        print("  warm medians", *(f"{field} {median(r[field] for r in warm):.3f}" for field in warm_fields))
        if cohort != ARCHIVE:
            for count in (1, 2, 4, 6):
                durations = [r["ms"] for (_, name), r in sample.items()
                             if name != "cold" and r["objects"] == count]
                assert len(durations) == (42 if count == 1 else 21)
                print("  simultaneous objects", count, "ms", formatted(durations))
            runs = list(per_run(tasks, sessions, key))
            for field in ("cold", "warm", "ms", "bytes", "up", "cold_bytes", "warm_bytes"):
                print(f"  {field:>12}", formatted(r[field] for r in runs))
            if (inner == "h3" and route in DIRECT) or route in ("previous-h3", "fwp-h3"):
                for way in ("up", "down"):
                    print("  short-header spin changes", way, formatted(
                        int(r[way+"_flips"]) / int(r[way+"_pairs"]) for r in sessions[key].values()
                    ))
            if route in FWP:
                references = ["direct-A"]
                if route == "fwp-h3":
                    references.append("previous-h3")
                elif inner == "h3":
                    references.append("previous-wg-client")
                for name in references:
                    paired = list(per_run(tasks, sessions, (*key[:3], name)))
                    for field in ("cold", "warm", "ms", "bytes", "warm_bytes"):
                        print("  paired % change vs", name, field, formatted(
                            (a[field]/b[field]-1)*100 for a, b in zip(runs, paired)
                        ))
        if route == DIRECT[1]:
            groups = [key[:3]]
        elif route == DIRECT[0] and cohort != ARCHIVE:
            groups = [g for g in ROUTES if g[0] == ARCHIVE and g[2] == inner]
        elif route in FWP or route == "previous-h3":
            groups = [g for g in ROUTES if g[2] == inner]
            if inner == "h2":
                groups.append((ARCHIVE, "Chrome", "h3"))
        else:
            continue
        for group in groups:
            reference = tasks[(*group, DIRECT[0])]
            diff = compare(sample, reference)
            print("  D vs", *group, "direct-A", " ".join(
                f"{m} {d:.3f} ({lo:.3f}, {hi:.3f})" for m, (d, lo, hi) in diff.items()
            ))


if __name__ == "__main__":
    report(*load())
