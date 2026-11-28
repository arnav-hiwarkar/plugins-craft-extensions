# Plugin system status (paused 2026-11-28 10:30 IST)

Next steps from the 2026-11-28 study: `NEXT.md`. All work is stopped: no agents, no CI runs, no cargo, no watchdog. This page is the resume point. The plan and
every decision are in `BUILD.md`; the ranked backlog is `IMPROVE.md`; known gaps are `FOLLOWUPS.md`; process
lessons are `LESSONS.md` (all in this folder, `docs/kit/`).

## Where the code is

| Repo (Forgejo `ash/<name>`, GitHub `arnav-hiwarkar/<name>`) | Branch `kit` | CI on `kit` |
|---|---|---|
| craft-extensions-plugin-beta (kit, store, manager, CLI) | `319c6e6` | green: lint, wasm, Linux + macOS tests, bench, author, aarch64/riscv64 helper |
| effectcraft-pluginkit (EffectCraft) | `5b4ce23ce` | last full run green on `058037828` (all 8 jobs); later commits are CI-only |
| craft-launcher-plugin-beta (launcher) | `4ab4b28` | green: fmt, clippy, tests, web build (Linux, Windows) |

Default branch of the craft-extensions fork is now `kit` (for CI caches). Nothing went to storytold.

### Unfinished branches (not on `kit`; each is pushed to Forgejo)

| Repo | Branch | State | Next step |
|---|---|---|---|
| craft-extensions | `kit-compat` 954580c | Done, targeted CI green. Compatibility gating: never install/update/enable a release the app can't run; shows the reason. | Sol review, land, then EffectCraft + launcher adopt `StoreBackend::open(Vec<App>)`, `Registry::for_app_at`, `Refusal::Incompatible`. |
| craft-extensions | `kit-native-batch` 6b4f571 | In progress: helper lanes, staged calls, shared memory started; native bench case added. Not measured yet. | Finish, measure native vs wasm (target <= 1.2x), CI, review. |
| craft-extensions | `kit-caps2` ed6bd8e | In progress: parameter supervision + value-to-text (kit side). | Finish kit side, then EffectCraft side + GPU-loss fallback. |
| craft-extensions | `kit-staged` c55a6e6 | Abandoned (replaced by the immutable store). | Delete when convenient. |
| EffectCraft | `kit-store2` e6939c218 | EffectCraft on the immutable store + all 5 review fixes; targeted CI green (UI, package, plugins passed on the review-fix build). | Final targeted `checks tests` run, land, then launcher/EC re-pin. |
| EffectCraft | `kit-gpumeasure` 0d5e96138 | GPU counters + mixed-stack `gpu-bench` CI job with a baseline. | Read its numbers, review, land. |
| EffectCraft | `kit-prooffix` d1e999766 | Small Mac-proof fixes (WGSL f32 literal, GL test, e2e golden compare + release CLI, xtask with CARGO_TARGET_DIR, shared plugin target, retro lock, empty-path warning). | Targeted CI, land. |

## What plugins can do (on `kit`, tested)

- Wasmtime effects on CPU and GPU from one plan; 21 host kernels with fusion; bands; region of interest; warm
  fused GPU plans build no new shaders.
- Panels (docked in upstream's DockArea, floating, status, bar), commands with arguments, tools with pen input,
  tasks, overlays, forms in DialogHost, app events.
- Hooks before save and export; identity skip; saved plugin identity with missing-plugin placeholders; translated
  labels; presets shared across apps; settings, help and change-log pages.
- Native plugins only in a sandboxed helper process (macOS sandbox-exec, Linux landlock + seccomp + no network),
  killed on deadline, restarted, quarantined after 4 crashes; shipped next to the app in every desktop package;
  unavailable (not failing) on Windows and FreeBSD.
- Store: signed catalogue (ed25519, serial, expiry, revocations), immutable versions by digest with one atomic
  `store.json`, per-app consent bound to the digest and installation id, staged updates, rollback, leases, GC;
  manager in EffectCraft (Plugins menu, manager window) and the launcher (Plugins tab over all apps).
- Author tools: `craft-ext new/build/pack/check` with fixtures, `--bless`, one-line diagnostics; a CI job proves
  new -> pack -> check in an empty folder. Local signed catalogues for testing (`craft-ext store index build`).

## Measured performance (Apple M5, Metal, release; and CI bench)

- Kit bench (1080p): pointwise 5.8 ms, banded neighbourhood 4.4 ms, host blur 11.3 ms, fused plan 4.7 ms,
  sparse 4K generator 10.0 ms, 1,000 host calls 0.6 ms, cold start 100 ms, warm start 2.3 ms.
- This run's wins: banded renders move half the bytes (66.5 -> 33.4 MB); warm fused GPU plans build 0 shaders
  (was 1 per frame); pooled frames clear only written rows.
- Plugin vs built-in: within 1.2x on GPU 6 of 13, on CPU 3 of 13. Worst CPU: neon 9.2x, posterize 6.5x,
  spotlight 4.5x. Worst GPU: spotlight 5.4x, beam 2.7x, ramp/edges/curves ~2.1x.
- A CPU-only plugin in a GPU comp adds 4.5-5.9 ms (frame read back and uploaded again).
- Native plugins are ~10x slower than wasm through the helper (Retro CRT 198.6 vs 19.2 ms; 12.3 ms before the
  helper). Fix in progress on `kit-native-batch`.
- GPU and CPU output match within 0.009 %. The M5 supports timestamps, f16, subgroups (4-64), 256 B immediates.

## Proofs run

- Mac: store end to end (13/13 plugins installed from a signed catalogue, approved, running; 11 renders
  byte-identical), e2e.sh 25/25, plugin GPU tests 41/41, UI plugin tests 78/78, helper sandbox 12/12.
  Report: `build-1127/notes/mac-proof.md` on archbox.
- Windowed check (partial, stopped by the owner): main window, Plugins menu, manager Discover/Installed/details
  captured (`scratchpad/build/windowed/*.png`). Not yet checked: a plugin effect in Effect Controls, a docked
  plugin panel, the missing-plugin placeholder, keyboard focus.
- UI defects seen in the manager: Discover cards have uneven widths; permissions show an empty reason
  ("document.read:") instead of the built-in summary; every card says "Permissions shown before install";
  installed details show only Uninstall (no Turn on); tier and version are plain text, no icons.

## What's left, ranked

1. Land the finished branches above (compat, store2, gpumeasure, prooffix) after their reviews.
2. Native helper speed (`kit-native-batch`).
3. GPU round trip: batch consecutive CPU effects; rewrite simple reference plugins (tint, curves, posterize,
   edges, ramp, spotlight) as kernel plans.
4. Manager UI fixes from the windowed check; finish the windowed check (Effect Controls, docked panel, missing
   placeholder, keyboard).
5. Capabilities: supervision + value-to-text (`kit-caps2`), GPU-loss CPU fallback, shared compute cache, panel
   keyboard and screen-reader coverage, transitions, two-output effects.
6. Store through automation (EffectCraft CLI can't browse/install from the catalogue).
7. GPU efficiency: viewer ROI on the GPU, uniform ring, per-effect GPU timestamps.
8. Distribution: CI re-signs the catalogue every 6 h, then TUF 2-of-3; author publishing Action.
9. Cold start: precompile at install (signed .cwasm).
10. Safety: Windows native sandbox, macOS helper lifetime gap (250 ms), per-plugin memory/disk caps, fuzzing.
11. Later by decision: importers/exporters, audio, AI models, web runtime, other apps.

## Decisions for the owner

- Who holds the catalogue's root keys (2-of-3), and the catalogue re-sign before its index expires on 13 Dec.
- Whether to keep a native plugin path at all before the helper matches wasm speed.

## Infrastructure (to resume)

- archbox workspace `/home/ash/projects/plugin-beta/build-1127/`: clones `cx`, `ec`, `launcher`, `catalog`;
  worktrees in `wt/`; scripts `bin/wt`, `bin/cargo` (2 slots, -j 3), `bin/land`, `bin/ci <repo> <ref>
  [packages] [filter] [jobs]`, `bin/watchdog` (stopped); notes per unit in `notes/`.
- Mac clones in `pluginkit/wt/` (`cx-manager`, `cx-dirty`, `launcher-kit`, `ec-kit`). 246 GB of stale build
  folders were removed; active ones kept.
- CI: `ci/**` branches; runs name their jobs; never a full EffectCraft run (owner rule 20).
