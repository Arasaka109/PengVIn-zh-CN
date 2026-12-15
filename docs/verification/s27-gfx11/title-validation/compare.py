"""Compare the three completed laps; never launch the title."""
from pathlib import Path
import json
import gzip
import math

root = Path(__file__).parent
labels = ("on1", "off", "on2")
reports = {label: json.loads((root / f"{label}-s27.json").read_text()) for label in labels}
previous = {label: json.loads((root.parent / f"{label}-saved-shape.json").read_text()) for label in labels}
rows = {}
for label, report in reports.items():
    path = root / f"{label}-gpu.json"
    gpu = json.loads(path.read_text() if path.exists() else gzip.decompress(path.with_suffix(".json.gz").read_bytes()))
    assert gpu["frames"] == report["route_frames"]
    for key in ("deep_frames_left_out", "lists_never_run", "query_lists_pending_at_deadline", "query_lists_unreadable_at_retirement", "reusable_recordings_skipped"):
        assert gpu[key] == 0, (label, key, gpu[key])
    for row in report["rows"]:
        official = next(item for item in gpu["rows"] if item["shader"] == row["name"])
        assert math.isclose(official["commands_a_frame"] * gpu["frames"], row["commands"], rel_tol=1e-12)
        assert math.isclose(official["ms_a_frame"] * gpu["frames"] * 1e6, row["gpu_ns"], rel_tol=1e-12)
        rows[label, row["id"]] = row

comparisons = []
for program in ("dfd3007e", "60c14790"):
    for label in labels:
        row = rows[label, program]
        assert row["calls_per_frame_histogram"] == {"1": reports[label]["route_frames"]}
        assert row["reversed"] == 0
    for metric in ("p50_us", "p95_us", "mean_us"):
        values = [rows[label, program][metric] for label in labels]
        old = [next(row for row in previous[label]["rows"] if row["id"] == program)[metric] for label in labels]
        spread = abs(values[0] - values[2])
        prior_spread = abs(old[0] - old[2])
        reductions = [values[1] - values[0], values[1] - values[2]]
        comparisons.append({
            "program": program, "metric_per_present": metric,
            "on1_off_on2": values, "on_pair_spread_us": spread,
            "prior_unselected_on_pair_spread_us": prior_spread,
            "off_minus_on_us": reductions,
            "both_clear_on_pair": all(delta > spread for delta in reductions),
            "both_clear_current_and_prior_spread": all(delta > max(spread, prior_spread) for delta in reductions),
        })
result = {"comparisons": comparisons, "scope": "one command per present for both programs; no whole-frame attribution"}
(root / "comparison.json").write_text(json.dumps(result, indent=2) + "\n")
print(json.dumps(result, indent=2))
