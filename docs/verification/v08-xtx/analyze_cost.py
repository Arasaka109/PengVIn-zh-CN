#!/usr/bin/env python3
"""Validate and summarize the six V08-COST replay logs, including every sample."""

import csv
import gzip
import hashlib
import json
import math
from pathlib import Path
import statistics
import sys


def median(values):
    return statistics.median(values)


def p95(values):
    return sorted(values)[math.ceil(0.95 * len(values)) - 1]


def analyze(directory):
    rows = []
    logs = {}
    fixtures = {"original": "original-float", "snorm": "snorm-xy",
                "asymmetric": "asymmetric-snorm-yx"}
    for first in ("stock", "candidate"):
        for suffix, fixture in fixtures.items():
            name = f"{first}-first-{suffix}.log"
            path = directory / name
            raw = path.read_bytes() if path.exists() else gzip.decompress(
                (directory / (name + ".gz")).read_bytes())
            text = raw.decode()
            if "COST SUMMARY: all pre/post parity and input-freeze checks passed" not in text:
                raise ValueError(f"Incomplete or failed run: {name}")
            if any(marker in text for marker in ("MISMATCH", "COST ERROR", "] FAIL")):
                raise ValueError(f"Failed correctness check: {name}")
            groups = {}
            for row in csv.reader(text.splitlines()):
                if not row or row[0] != "COST_SAMPLE":
                    continue
                _, actual_fixture, view, order, round_id, slot, arm, ms = row
                view, round_id, slot, ms = int(view), int(round_id), int(slot), float(ms)
                if actual_fixture != fixture or view not in range(3) or order not in ("AA", "ABBA", "BAAB"):
                    raise ValueError(f"Unexpected fixture/view/order: {row}")
                if round_id not in range(64) or slot not in range(4) or not math.isfinite(ms) or ms <= 0:
                    raise ValueError(f"Invalid sample: {row}")
                expected = "candidate" if order != "AA" and (
                    (slot in (0, 3)) == (order == "BAAB")) else "stock"
                if arm != expected:
                    raise ValueError(f"Unexpected arm: {row}")
                group = groups.setdefault((view, order), {})
                if (round_id, slot) in group:
                    raise ValueError(f"Duplicate sample: {row}")
                group[round_id, slot] = ms
            if len(groups) != 9 or any(len(group) != 256 for group in groups.values()):
                raise ValueError(f"Missing samples: {name}")
            logs[name] = {"sha256": hashlib.sha256(raw).hexdigest(), "bytes": len(raw), "samples": 2304}
            for view in range(3):
                for position in ("before", "after"):
                    check = f"[cost-{fixture}-view{view}-{position}] PASS (0 differing dwords)"
                    if text.count(check) != 1:
                        raise ValueError(f"Missing parity check: {check}")
                config = (f"COST_CONFIG fixture={fixture} view={view} first={first} "
                          "rays=65536 reps=16 rounds=64 warm_pairs=32 serialized=1")
                if text.count(config) != 1:
                    raise ValueError(f"Unexpected configuration: {name}, view {view}")
                aa = groups[view, "AA"]
                noise = []
                for r in range(64):
                    outer = (aa[r, 0] + aa[r, 3]) / 2
                    inner = (aa[r, 1] + aa[r, 2]) / 2
                    noise.append(abs(100 * (outer - inner) / outer))
                for order in ("ABBA", "BAAB"):
                    samples = groups[view, order]
                    stock_slots = (0, 3) if order == "ABBA" else (1, 2)
                    fixed_slots = (1, 2) if order == "ABBA" else (0, 3)
                    stock = [statistics.mean(samples[r, s] for s in stock_slots) for r in range(64)]
                    fixed = [statistics.mean(samples[r, s] for s in fixed_slots) for r in range(64)]
                    reduction = [100 * (a - b) / a for a, b in zip(stock, fixed)]
                    rows.append({"fixture": fixture, "view": view, "first": first, "order": order,
                                 "stock_median_ms": median(stock), "fixed_median_ms": median(fixed),
                                 "paired_reduction_median_pct": median(reduction),
                                 "aa_abs_median_pct": median(noise), "aa_abs_p95_pct": p95(noise),
                                 "median_reduction_exceeds_aa_p95": median(reduction) > p95(noise)})
    return {"samples": 13824, "parity_checks": 36, "logs": logs, "comparisons": rows,
            "method": "Median of 64 paired round reductions; each arm is the mean of two samples. "
                      "A/A compares outer and inner stock means, with nearest-rank p95 absolute difference. "
                      "Each sample times 16 serialized dispatches and reports ms per dispatch. "
                      "This is isolated synthetic replay cost, not title or frame performance."}


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: analyze_cost.py LOG_DIRECTORY")
    print(json.dumps(analyze(Path(sys.argv[1])), indent=2))
