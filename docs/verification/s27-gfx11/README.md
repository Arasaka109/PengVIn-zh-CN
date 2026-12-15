# S27 on RX 7900 XTX

Refs #2535. Draft from `6f77b8c08`: guarded RDNA 3 selection of the existing ray-bin-offsets native module. No GLSL or descriptor helper changes. Main remains unchanged pending review. Three title laps now validate the S27 dispatch reduction below; no frame-time gain is attributed to this change.

## Selection and parity

Only `compute:473`, program `dfd3007e` (`CS_GenerateRayBinOffsets_d9de1a55_Wrapped`), matches the exact 768-byte digest and compute/CBV ABI. Same-name sibling `0a129c54` is `compute:2078` and stays excluded. RDNA 3 requires raw descriptors, identity addresses, native wave64 and `gfx11_native_buffers`; disabling fast shaders or native-buffer support was verified through the production callback against the direct translator in separate processes.

The shared shader already uses the GFX11/GFX12 six-bit buffer format table and OOB descriptor layout. The existing `PENGVIN_GFX12` build variant is reused byte for byte; no new module or duplicated matcher is needed.

Hardware: RX 7900 XTX 24 GB, RADV NAVI31, patched Mesa 26.3.1 (`fec8830e9c94`), 10 ns timestamp period. Replay is adapted from the RDNA 2 fixture at `44c04fc18ef9059d52f187a5c5af98de607062b7`.

- Direct GFX11 translation: 5,928 words, SHA-256 `d35d5cae59fb304fa1296dcda2a844cddffa1e02315739f402be78ebd0762ae6`.
- Shared candidate: 4,787 words, SHA-256 `bbb011cb808740913755f90e2efc19f2b9885e584e51a327d72c237a55103610`.
- Before changing selection: both creation orders passed 312/312 model fixtures per arm, including 214 direct single-group full-arena comparisons, all 43 descriptor cases, and the 8/7/9 controls. Both sparse/dense GenerateRayBins consumer chains passed on both arms. The model allows legal inter-group reservation ordering and the consumer's per-bin append ordering; it does not require a nondeterministic order to be identical.
- After adding the draft selection: both creation orders passed again, the production callback matched the candidate bytes, and 23 ABI/target mutations plus altered code and length were rejected by the production matcher.
- The 8/7/9 negative controls changed 9/6 dwords (including one input descriptor), and a one-bit output mutation changed one dword.

## Isolated replay timing

Four fresh processes: two repetitions of each pipeline creation order, with the process order reversed in repetition two. Each process repeats all parity checks before timing. Five synthetic 3×2 populations, two order starts, ABBA/BAAB/AAAA, 32 four-dispatch blocks each: **15,360 raw intervals**. Every dispatch resets the arena. Eight warm-ups per arm precede each shape. Timestamps include the normal replay's command binding/push setup and one dispatch; they are not title timings.

| Population | Translator µs | Candidate µs | Reduction | Largest same-shape A/A deviation | Comparisons above that deviation |
|---|---:|---:|---:|---:|---:|
| Uniform 16,384 rays/bin | 410.25–628.46 | 28.28–39.90 | 93.11–93.65% | 0.0803% | 16/16 |
| Diagonal 131,072 | 2,400.11–2,403.17 | 26.32–26.39 | 98.90% | 0.0217% | 16/16 |
| Skewed up to 127,903 | 410.81–411.72 | 29.50–29.57 | 92.81–92.82% | 0.0316% | 16/16 |
| Moderate up to 2,049 | 50.16–57.05 | 13.27–14.43 | 73.49–74.71% | 0.1890% | 16/16 |
| Sparse, 72 jobs | 11.50–12.56 | 12.90–14.37 | **12.17–14.41% slower** | 0.2451% | 0/16 |

The control is the largest absolute AAAA median percentage difference across all processes/starts for that same shape. This is an observed noise bound, not a confidence interval. All dense paired blocks won (2,048/2,048); the sparse fixture won only 7/512. Frequencies are not locked, and absolute times vary between processes; the paired differences and both creation orders are retained.

## Relationship to the saved laps

The initial input-shape audit used the three original FAST-AB recordings from `7f256ea8c` with that revision's reader, keeping each route's `(start, done]` present bounds. Command counts and total nanoseconds match every corresponding row in the prior exact-program analysis and official GPU exports. No reversed interval occurs in these rows.

| Lap | Included presents | S27 commands | Mean µs | Median µs | p95 µs | Minimum µs |
|---|---|---:|---:|---:|---:|---:|
| ON1 | 26,516–43,473 | 16,958 | 115.369 | 113.482 | 140.882 | 74.842 |
| OFF | 26,384–43,174 | 16,791 | 115.305 | 113.682 | 141.162 | 73.803 |
| ON2 | 29,314–46,090 | 16,777 | 115.672 | 113.881 | 141.602 | 74.001 |

All **50,526/50,526** S27 commands are direct dispatches with group product **1**, exactly one per present. None is at or below 60 µs. The consumer `60c14790` is also once per present, with group product 57,600 throughout. The sibling is approximately three calls per present and is reported separately.

**Closest measured fixture by translator interval is the moderate population**, at 50–57 µs, below the saved median of 113–114 µs and above the sparse 11–13 µs regime. The saved median lies between the moderate and uniform/skewed fixture costs. That is only a timing proxy: the recordings contain group products and timestamps, not the grid CBV or per-bin ray populations. One workgroup does not establish six active tiles or the synthetic 3×2 grid. Different queue context and neighboring work also prevent recovering inputs from duration. An exact input-shape match remains unproven; the sparse regression must not be dismissed on duration alone. The subsequent title comparison below directly measures S27 instead of inferring its inputs. Review is required before activation.


## Requested title validation: ON / OFF / ON

At the maintainer's request in [7721157308](https://github.com/lobomfz/PengVIn/issues/2535#issuecomment-7721157308), built the exact draft `d6ba8a5b72f103aee0f01e33a7279164f8ef4fdc` with the profiling profile. Binary SHA-256: `85ca2ba36789d1498f44e2fafab87a57f7f9fe7ccfa778715c17b797e6545c16`. An unrecorded OFF warm-up completed, followed by exactly three recorded downtown laps, ON/OFF/ON. No retries. Same binary, route and effective settings: 2560×1440 render/output, FSR 4 Native AA, frame generation off, uncapped, headless gamescope, draw timestamps, no CPU sampling or deep frames. Fast shaders is the only changed setting across these three laps.

| Lap | Included presents | Presents | S27 median µs/present | S27 p95 | Consumer median | Consumer p95 |
|---|---|---:|---:|---:|---:|---:|
| ON1 | 26,838–43,898 | 17,061 | 17.361 | 18.521 | 20.841 | 21.480 |
| OFF | 30,104–46,952 | 16,849 | 113.402 | 141.683 | 20.880 | 21.520 |
| ON2 | 25,740–42,712 | 16,973 | 17.401 | 18.560 | 20.880 | 21.481 |

S27 is `dfd3007e`; its consumer is `60c14790`. Each has exactly one direct dispatch per included present, with group products 1 and 57,600 respectively. Their per-command quantiles are therefore per-present quantiles. All command counts and nanosecond totals agree with the complete official GPU reports.

**S27 passes the requested comparison.** Median reductions are **96.041 / 96.001 µs** against an ON-pair spread of **0.040 µs**. P95 reductions are **123.162 / 123.123 µs** against **0.039 µs**. Both also exceed the prior unselected ON-pair spreads (0.399 µs median, 0.720 µs p95). Means are 17.449 / 115.093 / 17.496 µs, or 97.60–97.64 µs less per present in the two ON comparisons. The consumer median is effectively flat; its tiny p95 difference is reported without claiming an independent consumer optimization.

These are one OFF lap bracketed by two ON laps and an observed control spread, not a confidence interval. Other existing fast shaders also toggle. The exact matched S27 row and unchanged consumer establish the requested row-level result; no whole-title FPS or frame-time gain is assigned to S27. The sparse synthetic regression remains documented above.

All three runs exited successfully with `bench=done`, zero error-level log lines, zero urgent compilations, zero unstamped commands, deep-frame exclusions, pending/unreadable query lists, unrun lists or skipped reusable recordings. The reported programs have no reversed intervals. Recordings use the reader's first-submit attribution. Private `.pvprof` captures and full run logs are retained; no guest buffers or title assets are uploaded.

The earlier strict settings comparison exposed a schema migration in upstream `cc73fb5b6`: old `dev.fsr_sharpness=null` became `display.fsr_sharpness=0.0`. Source inspection confirms both leave the title's dispatch sharpening settings unchanged (the new override requires a value above zero). After normalizing only that migration and the log destination, effective settings match FAST-AB. The new laps' complete settings match one another except `display.fast_shaders`. Runtime upscaler context records confirm 2560×1440 render/output; no other nonzero size was recorded.

[Title evidence](title-validation/) contains all three complete GPU reports and summaries as byte-exact gzip files, exact S27/consumer distributions, launches, route bounds, settings/quality audits, comparison calculations and hashes. `compare.py` reads the compressed GPU reports directly and verifies their counts/totals before comparing both ON differences with their spread. The raw recordings remain local. No additional lap was launched for analysis.

## Reproduce and audit

Use a patched RADV ICD that supports the title's raw descriptors and identity addresses. With the locally configured driver:

```sh
cargo build --locked -p pengvin-gpu --example ray_bin_offsets
cargo run --locked -p pengvin-gpu --example ray_bin_offsets -- TITLE_DIR --expect-selected --parity-only
cargo run --locked -p pengvin-gpu --example ray_bin_offsets -- TITLE_DIR --expect-selected --parity-only --candidate-first
cargo run --locked -p pengvin-gpu --example ray_bin_offsets -- TITLE_DIR --fallback-off
cargo run --locked -p pengvin-gpu --example ray_bin_offsets -- TITLE_DIR --fallback-software-buffers
```

Omit `--parity-only` for timings; repeat both creation orders in fresh processes. The recorded timing runs preceded activation and therefore omitted `--expect-selected`; the candidate and translator bytes are unchanged. `sample,...` lines preserve every raw interval in µs. Run `python3 analyze.py` in this directory to regenerate all numeric results directly from the compressed original logs. It writes `timing-results.json`; the checked-in compressed result preserves the original analysis.

For saved recordings:

```sh
cargo run --release --locked -p pengvin-profile --example s27_saved_laps -- RECORDING FIRST_FRAME LAST_FRAME
```

Bounds are inclusive. The reader has no changes between the recording revision and this draft. `*-saved-shape.json` includes complete group-product/call histograms, quantiles and threshold counts for S27, its sibling and its consumer. Quantiles use the nearest index of the sorted samples.

Local checks passed: 31 native GPU-library tests, replay build, profile example check, rustfmt, and stripped native SPIR-V validation under Vulkan 1.3/1.4. Clippy completed with existing warnings outside the changed files. All 27 cached S27 artifacts across three build directories retained their hashes.

The initial post-selection check tried to set the backend translation target twice and failed before GPU replay. Its log is preserved as `selected-parity-translator-first.log.gz`; the corrected separate-process checks and full parity reruns are the `selected-parity-v2-*` and `fallback-*` logs. No failed GPU parity case or timing sample was discarded. No captured buffers, title assets or guest program bytes are included.
