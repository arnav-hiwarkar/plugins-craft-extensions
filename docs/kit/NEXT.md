# What to do next (2026-11-28 study)

Four read-only studies of landed `kit` and the six open branches: [runtime](study/runtime.md),
[capabilities](study/capabilities.md), [distribution](study/distribution.md), [adapter](study/adapter.md). Every
finding below comes from reading code, not running it; each check names the test that proves the fix.
Sizes: S under a day, M one to three days, L longer.

## Corrections to STATUS.md

- Plugin commands take no arguments (`plugin-sdk/src/plugin.rs:53`).
- The `kit-caps2` docs promise undo grouping and playback skipping that EffectCraft does not have.
- The worst GPU ratios (spotlight, beam) are CPU fallbacks: those plugins have no GPU plan, so they pay a full
  readback and upload. Consecutive CPU effects already share one transfer.
- The native slowdown is not per-row round trips: about 18 messages per frame but ~234 MB pushed through small
  socket buffers with bands run one after another.
- The full author guides and the richer tool (`cargo xtask plugin` render/dev/bench) live in EffectCraft; the
  kit's `craft-ext` has neither.
- EffectCraft's lock pins the kit 19 commits back (a3dd698), before the one-file store; the reference plugins
  build against a third SDK (`craft-libs-plugin-beta` 9b93c99).

## Branch verdicts

| Branch | Verdict | Blocking |
|---|---|---|
| cx `kit-compat` | hold | runtime approval skips the check; unversioned callers approve anything; rollback can promote a release no app runs; update reads the installed version before download, so a stale job overwrites a newer install or reinstalls after removal |
| ec `kit-store2` | hold | migration reads corrupt metadata as an empty store, backs the source up and never retries; catalogue releases import as local files, losing the archive digest (digest revocations) and origin (updates) |
| ec `kit-prooffix` | fix two, then land | the e2e golden compare renders through the kit harness, not the app; the lock check misses the 13 reference plugins |
| ec `kit-gpumeasure` | fix one, then land | exact hash of GPU float output fails on any Mesa update; make it informational, assert passes > 0, release build |
| cx `kit-caps2` | fix five, then land kit side | clamped value thrown away (13 survives on 0..10, and the test locks it in); `Range` not stored; format failures cached; NaN/inf accepted; no instance id |
| cx `kit-native-batch` | finish | Linux shared memory has no fixed extent (resize faults the app); a cancelled lane kills sibling calls; a stale lease clears a newer start flag |

## Plan, in order

### 0. Before 13 December (urgent)

1. Re-sign the catalogue (index expires 2026-12-13 04:25:50 UTC), then move signing to a protected CI workflow
   with central serials and expiry alerts. M. Check: two unattended publishes read by a clean client.
2. Pin the kit by revision in EffectCraft, the launcher and the reference plugins; `kit-rev --check` fails on a
   branch pin or mismatch. M. Without it a routine `cargo update` or the launcher converting the shared store
   leaves every plugin needing approval again in EffectCraft.

### 1. Correctness on landed code (small, safe, high value)

| # | Fix | Size | Check |
|---|---|---|---|
| 1 | A CPU render publishes pixels and cache writes only on success; cancel checks inside heavy kernels (today a late band failure shows a half-applied frame) | M | late band trap, cancel after first band, cancel in a big bilateral |
| 2 | Catalogue serial floor and revocations durable: serialised cache commits, per source and root; unreadable cache never means "no revocations" | M | out-of-order refresh keeps the higher serial; revoked digest stays off |
| 3 | One export hook in `Session::write_output*` for every writer (Lottie, AEP, Blender, template, collect, XML copy, `render.frame`, `render_output`); save hook for `file.saveCopy`; hooks get a read-only host | S | every writer refused by a vetoing probe hook |
| 4 | One project-serialisation function for save, copies and autosave (autosave loses plugin identity) | S | recovered autosave names its missing plugin |
| 5 | Store changes upgrade effects without an undo step or dirty flag, off the UI thread | S | undo length and dirty unchanged after a store poll |
| 6 | Remember a GPU decline per effect; notes to the log, not a permanent error banner; reset on change | M | the frame after a decline records no GPU work |
| 7 | Report failed `Layout` calls; helper keeps one deadline across queue, start and exchange; host callbacks honour cancel | S | trapping layout shows its error; cancelled native render returns on time |
| 8 | SDK reports its API at describe; host refuses newer; `check` fails when `plugin.json` is lower | S | host test with an API-3 module |
| 9 | Manifest validation: duplicate ids, shortcuts, popup and slider defaults, settings panel ids, `@key` in forms translated | S | table test per rule |
| 10 | `CRAFT_PLUGIN_HELPER` only in debug and test builds; helper beside the Arch nightly CLI | S | release test ignores the variable |
| 11 | CLI and manager share one release selection (platform assets, id/version check) | M | newer unsupported release does not hide an older valid one |
| 12 | Plugin loads outside the global `Plugins` lock; timeouts and cancel for headless `plugin.run` and task waits | M | worker stays fast during a 5-plugin reload; CLI gets a timeout |

### 2. Land the open branches

Fix the blockers above, merge `kit`, targeted CI only, land: prooffix, gpumeasure, caps2 (kit side), compat,
then store2 with the launcher bump. Delete `kit-staged` and the empty `kit-caps`.

### 3. Speed

| # | Work | Size | Check |
|---|---|---|---|
| 1 | Finish `kit-native-batch` on current kit: keep the WGSL cache, fixed shared extent, per-lane cancel, legacy libraries serial unless they opt in, budgets | L | Retro CRT and the probe at 1080p and 4K within 1.2x of wasm, same pixels, crash/restart on Linux and macOS |
| 2 | GPU plans for spotlight and beam; posterize and spotlight as host pointwise plans; profile neon's repeated stencil and halo | M | per-plugin ratio and guest bytes in the bench |
| 3 | Decide GPU eligibility before uploading; keep CPU pixels resident across declines; keep a successful GPU prefix | M | one readback and one upload around two CPU effects |
| 4 | Wasm memory budget across plugins (pooled guests keep their biggest buffer) | M | peak and retained memory across bundles and sizes |
| 5 | Uniform ring, batched loop-flag reads, viewer ROI on the GPU, per-effect GPU timestamps | M/L | allocations per encoder, crop parity |

### 4. Manager and app UI

- Manager: Turn on in installed details (`ext-manager/src/ui.rs:276` draws nothing in app scope); permission
  summary when the reason is empty; equal card widths; drop "Permissions shown before install" until the
  catalogue carries permissions; tier badges; show catalogue age. S. Kittests for Turn on and permission text.
- Keyboard and screen reader through docked and floating plugin panels and the manager (floating panels likely
  get no typed keys). M.
- Overlay context uses the real preview scale and offset (handles drift at reduced resolution). S.
- Finish the windowed check: plugin effect in Effect Controls, docked panel, missing-plugin placeholder, keyboard.
- Replace test sleeps with events; adapter tests under nextest (20 clean runs). M.

### 5. One platform for every app

- Move the generic ~70% of EffectCraft's ~7,000-line adapter into the kit: `Lifecycle<A: AppAdapter>` from
  `manage.rs`, the panel job queue and lanes from `panels.rs`, and a `craft-plugin-wgpu` crate for the GPU
  executor. A second app then needs about 1,500-2,000 lines. L. Check: a minimal test host in cx under 2k lines.
- One author toolchain: fold `xtask plugin` (render, dev, bench) into `craft-ext`, move the guides into the kit,
  pin the SDK version in `craft-ext new`, rustdoc on the public SDK. M.
- Smaller upstream patch: today 199 upstream files changed and 33 deleted (including upstream's active
  `helper-host`); stop deleting, switch old paths off at runtime; the engine hooks, `effects::dynamic`, cancel
  plumbing and GPU counters are upstreamable seams (owner decides whether to offer them). L.

### 6. Capabilities

In order of what blocks real plugins: EffectCraft side of supervision and value-to-text (one undo per edit,
saved per instance); typed popups with stable ids, integer and seed params; command arguments and context;
typed project and keyframe API with batching (Glide, Tracker, Pulse, Curves stop hand-writing JSON; Tracker
stops reading params by display name); plugin-wide localisation and `host::locale()`; transitions; two-output
effects (keyers); mask feather, expansion and mode; larger project data than 4 MiB; shared compute cache and
GPU-loss fallback; audio effects.

Reference plugin bugs: Time Warp integrates speed wrongly; Pulse, Curves presets and Cookbook Pin split one
edit into several undo steps; Ember re-simulates from frame 0 each frame with an expression; Glide clears flags on
skipped keys.

### 7. Distribution

Store through automation (EffectCraft CLI browse, install, update, remove); author publishing Action with
identity, digest and permission-widening review; TUF roles, threshold roots, signed mirrors; discovery,
search and reporting. Paid plugins only by separate decision.

## Decisions for the owner

1. Who holds the catalogue root keys, and who re-signs before 13 December.
2. Keep the native plugin path before the helper reaches wasm speed?
3. Network for sandboxed plugins limited to declared domains (today: none; stock browsers and cloud tools need
   native plugins instead).
4. Offer the plugin seams upstream as small PRs, or keep carrying the patch.
5. Paid plugins: in or out.
