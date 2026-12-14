# V08-XTX: consolidated GFX11 ray binning

This consolidates the GFX11 enablement from #2616 and selector correction from #2635 on `fast-shaders` after #2640 and #2643. It retains the shared UV selector logic and elected-lane histogram addressing. The only production additions are the GFX11 registry entry, its existing ABI checks plus native-buffer requirement, and GFX11 descriptor/sampler handling.

Hardware: RX 7900 XTX 24 GB, GFX11.0; patched RADV Mesa 26.3.1 `fec8830e9c94b1d67f3d8469467d5529fb2978cd`. All inputs are owned synthetic data. No new title run or capture is involved.

## Production identity and preservation

Base: `709ecbed3c1ae8f14299c341e9fec8cb29169125`, including merged #2643 and the RDNA 2 foliage integration.

| Module | Words | SHA-256 |
|---|---:|---|
| Translation | 205,953 | `598380ed995d2b88d9a88332d99d0aca04aa6380f5cbf22b858ea1fba4626c3e` |
| GFX11 production native | 33,063 | `8908130475c97531ebbcf4d268d976330aca04abfe9c4625b92c6c39f9bb0b8f` |

The native export comes from `translation_requests_asked`, using the actual device target, saved root flags and production preparation. It matches `ray_binning_gfx11.identity.ftz.spv` byte for byte. The direct translation is checked against a production export built with only this native match disabled; the matcher is restored afterward. The current export remains byte-identical after rebasing.

The exact production `build.rs` was run for the parent and candidate. All **159 existing SPIR-V files are byte-identical**, including every GFX12 and RDNA 2 file. Five GFX11 files are added. Both added validation variants pass `spirv-val --target-env vulkan1.3`; the hardware modules use private RADV extensions.

## Compiler resources

Fresh cache-disabled RADV compiler statistics use the same production SPIR-V modules as correctness and timing. Both have 108 SGPRs and zero spilled registers or scratch. Translation uses 168 VGPRs, 7,168 B LDS and 104,764 B code; native uses 96 VGPRs, 2,048 B LDS and 32,760 B code. The compiler reports 5 versus 16 subgroups per SIMD. These are resource limits, not measured runtime occupancy or bandwidth. [Exact statistics and diagnostics](evidence/compiler-resources.json) are retained separately from timing.

## Correctness coverage

The [owned connected replay](s08_parity_replay_uv.c) extends the [earlier V08 witness](https://github.com/lobomfz/PengVIn/tree/5de54f4f4ae1d518df0d9de4c3d81b3d7e8932e1/docs/verification/v08-uv), itself based on the connected S08 fixture from #2571. It dispatches the complete production programs, including ray queries, materials, textures and both histogram reservations.

- **504 histogram cases:** two reservations × four independent ADD_TID flag combinations × 63 leader/multiplicity pairs. Leaders span 0–31; multiplicity is one or the remaining wave, deduplicating the identical lane-31 case.
- Stock output first identifies 32 distinct pixels for each target bin (2 and 77). Inactive lanes use distinct invalid pixels. Pixel outputs therefore have no overlapping writers.
- Both full 16,384-word histograms are checked against independently specified seeded counts. The active reservation changes exactly its selected bin; the other reservation remains unchanged. All connected buffer/image outputs match, and the input arena remains unchanged.
- **18 symmetric and 42 asymmetric/boundary UV cases**, with stock observations first, stock identity repeats, input freezing, selector swaps, absent Z/W, explicit constants and complete-record boundaries.
- **11 original positive cases**, including partial waves, null TLAS and reflection disable, plus the deliberate output-bit negative control.

The histogram regression control builds the same shader with only the elected-lane addition removed (`uint index = first;`). It fails 244 of the 504 cases, 122 at each reservation, while the corrected module passes all 504. The [lossless logs and build manifest](evidence) retain the results. It is an isolated diagnostic mutation, never a production change.

### Corrected chunk count

The earlier replay encoded `(count - 1) << 27`. The program extracts the five-bit count and then subtracts one. Thus the earlier nominal 32-lane fixture executed 31 lanes, and its partial-wave labels were also inaccurate. This replay encodes `count & 31`, where zero selects all 32 lanes through unsigned wraparound. The controlled histogram expectations exposed the error: stock and candidate both incremented by 31 when 32 was required.

All correctness results above were rerun after correcting the fixture. Earlier evidence is preserved, but its workload labels and timings must not be presented as results for this corrected 32-lane workload. [Fresh corrected-workload cost measurements](COST.md) show 9.02–14.97% lower synthetic dispatch cost across both timing orders and process starts. All 36 comparisons exceed their A/A p95 variation. This is not a title/frame-performance claim.

## Reproduction

Build the exporter with `cargo build -p pengvin-gpu --release --example v08_uv_export`. Run it with `TITLE_DIR NATIVE_ROOTS OUT_DIR`, using the patched RADV ICD and disabling implicit layers. Its shader bytes and disassembly are local diagnostic outputs, not repository attachments. Use the matching saved `first-uses/native-roots.bin` journal.

```sh
gcc -O2 -Wall -Wextra -Wno-missing-field-initializers \
  s08_parity_replay_uv.c -o s08-replay -lvulkan -lm
s08-replay stock.spv production.spv --histogram-leaders
s08-replay stock.spv production.spv
s08-replay stock.spv production.spv --uv-witness
s08-replay stock.spv production.spv --uv-boundaries
```

Run each UV invocation in a fresh directory because it saves complete output snapshots. Hardware diagnostics are opt-in and are not default `cargo test` cases. The extended matcher test guards wrong ABI/target/code and the GFX11 native-buffer requirement.
