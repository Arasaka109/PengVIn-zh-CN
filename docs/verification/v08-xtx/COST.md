# Corrected 32-lane GFX11 replay cost

These are fresh measurements of the consolidated production module, using the corrected chunk-count fixture. They do not reuse the earlier 31-lane measurements and do not establish title/frame performance.

RX 7900 XTX 24 GB; patched RADV Mesa 26.3.1. Production translation `598380ed…`, native `89081304…`; exact identities and correctness are in [README.md](README.md). Each fixture dispatches 2,048 complete 32-lane waves (65,536 input rays), with three views and 16 serialized dispatches per timestamp sample.

Each of two separate process starts runs A/A and both ABBA/BAAB orders; the second process reverses which order comes first. There are 64 rounds per order, four samples per round, warmups, full-output comparisons before and after each view, and an unchanged input-arena check. Every timestamp is retained: **13,824 samples**, **36 exact pre/post comparisons**, **36 paired comparisons**. Every paired median reduction exceeds its corresponding A/A absolute p95 variation.

| Fixture | Paired median reduction range | Largest A/A absolute p95 |
|---|---:|---:|
| original-float | 9.02–14.85% | 3.18% |
| snorm-xy | 9.59–14.54% | 5.47% |
| asymmetric-snorm-yx | 9.17–14.97% | 1.87% |

The range covers all three views, both timing orders and both process starts. It is a sensitivity over these owned fixtures, not a bound for other workloads. Histograms use ordinary ADD_TID-clear descriptors during timing; ADD_TID corner cases are correctness coverage, not a claim about their live frequency. Correctness, compiler diagnostics and timing are separate runs.

[All samples, hashes and per-cell results](cost) are retained losslessly. Run `python3 analyze_cost.py cost` to regenerate the summary. The analyzer rejects missing, duplicate, nonfinite or mislabeled samples, incomplete runs and missing pre/post checks. No post-hoc sample removal is used.
