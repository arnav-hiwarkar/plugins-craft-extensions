# Measuring the plugin path

Speed changes on the plugin path are proven by counts, not by wall time. The host counts its work,
a bench suite runs a fixed set of cases over the probe plugin, and the `bench` job in
`.github/workflows/kit.yml` fails when a count rises or a pixel digest changes.

## What is counted

`craft_plugin_host::Counters` holds process-wide counts. `Counters::reset()` zeroes them and
`Counters::snapshot()` reads them. The scalar counts are relaxed atomics and always on. The per-kind
call counts need the `testing` feature, because naming a call parses its request.

| Counter | Counted at |
|---|---|
| `plugin_calls.<kind>` | `Engine::call`: every call from the app into a plugin (`render`, `pass`, `layout`, `describe`, ...) |
| `host_calls.<kind>` | `serve::guarded`: every call from a plugin back into the host (`cache_has`, `log`, `frame`, ...) |
| `pixels_to_plugin`, `pixels_from_plugin` | `runtime::pixels`: pixels staged into plugin memory and copied back out |
| `bytes_to_plugin`, `bytes_from_plugin` | the above as bytes, plus call requests and replies, host-call requests, replies and their data |
| `plan_steps`, `fused_passes`, `host_kernel_passes`, `plugin_passes` | `Plugin::run_passes`: steps the CPU plan runner ran and what each was |
| `gpu_steps`, `wgsl_builds` | `kernels::lower`: host GPU steps a plan lowered to, and WGSL sources generated because the shader memo had no entry for a fused step's shape |
| `instantiations` | `WasmModule::instantiate` |
| `module_loads`, `module_compiles` | `WasmModule::load`; a compile means the compiled cache had no entry |
| `helper_spawns` | `Helper::spawn` (native plugins) |

Lowering keeps a fused step's WGSL apart from its numbers. The text depends only on the step's
shape: its kernel sequence, blend and transfer variants, input references, data offsets and
resampled input. Parameters, time and frame size travel in `f`, `u` and `data`, which the app
already binds as the pass uniforms and data buffer. `lower` keeps the 64 most recently used shapes,
so a warm frame builds no WGSL. `GpuStep::key` is an FNV-1a fingerprint of `GpuStep::wgsl` and `GpuStep::entry`, equal
whenever both are; library kernels get a distinct key per entry point. An app may look its
pipelines up by it, but must compare `wgsl` and `entry` before reusing one, since a 64-bit
digest can collide.
`GpuStep::wgsl` stays a `String`, so existing callers compile unchanged.

The host does not see GPU uploads, downloads or dispatches: the app runs the lowered steps. Those
counts belong to the app's GPU crate (study S3).

## The suite

`cargo run --release -p craft-plugin-host --example suite --features testing -- [--json out.json] [--check bench/baseline.json]`

It builds the probe plugin for `wasm32-unknown-unknown` (as `tests/it` does), loads it sandboxed and
runs each case on a rayon pool of the case's thread count, so band counts do not depend on the machine.

| Case | Effect | What it shows |
|---|---|---|
| `pointwise-1080p` | `invert` | one band, in-place pixels in and out |
| `neighbourhood-bands-1080p` | `shift-down`, 4 threads | four bands and the halo rows each one stages |
| `host-blur-1080p` | `host-kernels` blur | a plan run by a host kernel: one layout call, no render call |
| `fused-plan-1080p` | `host-kernels` matrix then light alpha | two pointwise passes fused into one step; also lowered for the GPU |
| `sparse-generator-4k` | `sprite`, drawn | a 200x200 sprite in 4K: only drawn rows come back |
| `host-calls-1000` | `host-calls` | 1,000 `cache_has` calls in one render |
| `instantiate-cold` | `invert` 64x64 | fresh data folder: compile, describe, instantiate |
| `instantiate-warm` | `invert` 64x64 | the same folder again: compiled and described from the cache |

Frame cases load the plugin, render one warm-up frame, reset the counters, then count exactly one
frame (its layout call included). The two instantiate cases count from the load. Each case also
reports a 64-bit FNV digest of the output pixels and drawn rectangle, and a wall time (median of 5
frames, or the single cold or warm run). Wall time is never checked: CI runners are noisy, and
timings come from the owner's Mac.

## Reading the job

The `bench counters` job prints a table (case, threads, ms, bytes to and from the plugin, digest),
then any notes, then the measured baseline as JSON, then the result. It fails when:

- a counter is higher than the baseline (`plugin_calls.render rose from 1 to 4`);
- a digest differs from the baseline (the output changed);
- a suite case is missing from the baseline, or the baseline names a case the suite no longer has.

A counter lower than the baseline passes with a note: lower the baseline in the same change to keep
the gain. A case marked `"pending": true` passes and only prints its values. In
`neighbourhood-bands-1080p` (4 threads) `instantiations` is reported but not checked: how many
pooled instances the bands create depends on scheduling. The artifact `bench-out` holds
`bench-out.json`. Digests are for the `ubuntu-latest` x86_64 runner.

## Updating the baseline

`bench/baseline.json` has one entry per case: `{"pixels": "<digest>", "counters": {...}}`, or
`{"pending": true}`. `bench-out.json` has the same `cases` shape plus `threads` and an `ms` map, both
ignored by the check, so to accept a run copy it over the baseline:

1. Download `bench-out` from the run (`gh run download <id> -n bench-out -R arnav-hiwarkar/<repo>`).
2. Copy it to `bench/baseline.json`, or copy only the cases you mean to change.
3. Commit with the reason: which change made the count move, and why the new number is right.

Raise a count or change a digest only on purpose, with that reason in the commit message.

## Panel UI cases

`crates/plugin-ui/tests/bench.rs` holds two ignored tests that print a table: the minimum of 7 runs
and the median. They run only on request:

`cargo nextest run -p craft-plugin-ui --release plugin_ui_hover_cost --run-ignored only --no-capture`
(and `plugin_ui_speed` for the older cases).

| Case | Test | What it shows |
|---|---|---|
| (a) 5,000-shape canvas | `plugin_ui_hover_cost` | build, encode and decode, and one hover call through `Retained` (push, start, build, encode, decode, finish) |
| (b) 300 widgets, 10 menus | `plugin_ui_hover_cost` | `Retained::push` of one hover event while a call is in flight |
| (c) 20 custom-control rows | `plugin_ui_hover_cost` | 20 drawn surfaces asked to start for 100 idle frames; asserts 0 calls |
| (d) idle panel, 100,000 rows | `plugin_ui_speed` | build, wire, host cycle, paint; asserts 0 idle calls |

Relation kept: case (c) makes 0 calls over 100 idle frames. Wall times are for the owner's Mac and
are trusted only from a quiet machine; the table below records the load they were taken at.

| Case | per | min of 7 | note |
|---|---|---|---|
| (a) canvas build | pass | 74.2 us | 5,000 shapes |
| (a) canvas wire | encode+decode | 3,391 us | 442,570 bytes |
| (a) canvas host | hover call | 3,214 us | |
| (b) menus push | hover event | 0.4 us | before menu ids moved to `finish` |
| (c) control rows idle | frame | 0.1 us | 0 calls over 100 idle frames |

Taken 2026-11-28 at load average 49 (not quiet), release build, before U3.
