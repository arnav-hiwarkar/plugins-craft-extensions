# Study 2026-11-28: EffectCraft plugin adapter (read-only)

Scope: ec `kit` 5b4ce23ce (Cargo.lock pins cx `kit` at a3dd698), cx `kit` 319c6e6, unlanded ec `kit-prooffix`
d1e999766 and `kit-gpumeasure` 0d5e96138. Nothing was built, run or pushed; every finding below comes from reading
the code and git history. "Verified" here means checked against the code, not run.

## 0. The status docs, checked against the code

| Claim (cx docs/kit) | What the code says |
|---|---|
| STATUS: cx `kit` is `2a3bf10` | Out of date: it is `319c6e6` (2 docs commits later). |
| EC depends on the kit "by git" | It uses `branch = "kit"` (Cargo.toml:64-71), not a `rev`. Cargo.lock pins **a3dd698**, which is 19 commits / +2,547 lines behind cx `kit`. That gap includes the immutable store (`61eb832`..`53ae3c9`, store.json), which mac-proof.md says EC at a3dd698 cannot read. Any `cargo update` turns this into a silent store-format break. |
| FOLLOWUPS: export hooks not called for timeline pre-render and frame export | **Fixed on `kit`**: `cmd/timeline.rs:214`, `cmd/frame_export.rs:214`, `cmd/comp_more.rs:279`, `render_queue.rs:671/860`. Other writers still skip the hooks (see 3.1). |
| FOLLOWUPS: missing-plugin placeholder shows the id | Fixed for saved projects (`plugin_refs::plugin_name` reads the saved `name`). Still wrong after a crash recovery, because autosave doesn't record plugin identity (3.2). |
| STATUS: "Hooks before save and export" | Only partly true (3.1). |
| mac-proof: WGSL literal and GL test failures | Fixed on `kit-prooffix` (reviewed below). |
| STATUS: reference plugins prove the kit | The 13 reference plugins pin **`craft-libs-plugin-beta` rev 9b93c99** (e.g. `plugins/cookbook/Cargo.toml:12`), a different repo and SDK revision from the one the app hosts. `kit-rev --check` passes because of its "moved kit" branch (`xtask/src/kit_rev.rs:49`): it only checks that the plugins agree with each other. The e2e and golden runs prove an old SDK against a new host. |

## 1. How much of the adapter is generic

Lines of non-test code today:

| Area | File(s) | Lines | Generic share | What is app-specific |
|---|---|---|---|---|
| Plugin lifecycle and store | `crates/plugin/src/manage.rs` | 1,129 | ~85% | `APP_ID`/`APP_VERSION`, `effects::Engine` and `data_only` registration, `Session` plumbing (`refresh_session`, `items()` -> `PluginItem`), the `plugin.*` JSON command table |
| Panels, lanes, forwarding, undo folding | `panels.rs` | 1,004 | ~70% | `Gesture::fold` (EC `History`), `Target::set` (`prop.set`), `pressable` (EC property tree) |
| Effect bridge | `effects.rs` | 719 | ~45% | `declare`/`Placed` (EC `Value`/`ParamUi`), `RenderHost` aux/scene/layer reads, `GpuProgram` struct mapping |
| Permission gate | `gate.rs` | 495 | ~20% | EC command families, REFUSED and READ_ONLY lists, `frame_job`/`audio_job` |
| Small modules | data_only, forms, presets, locale, hooks, viewer, lib | 551 | ~70% | |
| GPU executor | `crates/gpu/src/fx_plugin.rs`, `plugin_draw.rs`, `guard.rs`, `shaders/plugin_kernels.wgsl` | 1,007 + 473 WGSL | ~90% (plain wgpu) | the `Enc`/`GpuContext` it records into |
| Engine | `effects/src/dynamic.rs`, `engine/src/plugin_refs.rs`, `plugin_hooks.rs` | 471 | ~60% | |
| UI | `plugin_view.rs`, `plugin_store.rs`, `plugin_tools.rs`, plus rows/overlay/dock glue (~300) | ~1,630 | ~40% | dock, tokens, automation ids |
| Author tools | `xtask/src/plugin/*` | 1,482 | 100% (duplicates `craft-ext new/build/pack/check`) | |

**Size of a second app's adapter today: about 7,000 lines** (crates/plugin about 3,900, GPU executor about 1,500,
engine and UI glue about 1,600), plus about 1,500 lines of xtask that should not be copied. With the extraction below
it would be about 1,500 to 2,000 lines: value mapping, gate policy, the render host and UI chrome.

### What should move into the kit, and where the seam goes

1. **`craft_plugin_host::Lifecycle<A: AppAdapter>`** (from `manage.rs` `Inner`: `start`, `stop`, `reconcile_store_with`,
   `refresh_store`, `poll_store`, the session-only copies, `info`/`PluginState`/`PluginInfo`, `approve_snapshot`,
   `migrate`/`copy_data`, `issues_url`, `report_url`). The seam is a trait the app implements:
   `trait AppAdapter { const APP: &str; fn version(); fn admit(&Contributions) -> Result; fn register(&Arc<Loaded>);
   fn unregister(&str); fn register_data(&str, Checked); }`. `EffectRegistry` already covers three of these
   (`effects.rs:30`). The kit should return a `Changed { effects: bool, items: bool }` instead of calling into `Session`.
   Drop the process-global `PLUGINS: OnceLock` (`manage.rs:745`). It makes the second `install()` in a process a silent
   no-op and couples tests to each other.
2. **`craft_plugin_host::forward`** (from `panels.rs`: `FORWARDED`, `serve_one`, `Remote::on_app`, `Bound::check`, the
   lanes in `worker`, the budgeted `Panels::frame`, `run_now`). The seam is
   `trait AppThread { type Session; fn project_epoch(&Session) -> Arc<AtomicBool>; fn host(&mut Session, &Loaded) -> impl Host; }`
   plus an undo hook `trait UndoFold { fn snapshot(&Session) -> S; fn fold(&mut Session, S, label) }`.
3. **`craft-plugin-wgpu`** (new kit crate from `fx_plugin.rs`, `plugin_draw.rs`, `guard.rs`, `plugin_kernels.wgsl`).
   It is wgpu code with no EC types except `Enc`. A second app would otherwise re-implement loop guards, draw passes
   and host kernels. The seam is `trait Recorder { fn image(w,h); fn dispatch(..); fn draw(..); fn read_loop_flag(..) }`.
   With it, the `GpuProgram`/`GpuPass` structs (`effects.rs:620-700`, `dynamic.rs`) become kit types and the 80-line
   mapping disappears.
4. **Generic value mapping**: `saved_to_wire`, `wire_to_saved`, `migrate`, `wire_params` and the `Placed` grid
   conversion need only an app trait `ParamValues` (the kit already has it). Move the bodies and leave `declare` in
   the app.
5. **Manager host glue**: `plugin_store.rs` `Manager::{start, advance, spawn}` (the store job thread and polling the
   generation) belong in `craft_ext_manager::egui` so the launcher and every app share them.
6. **Author tools**: delete `xtask/src/plugin/{new,dev,check,look}` in favour of `craft-ext`. Keep `xtask plugin
   <dir>` only as a thin wrapper, or drop it.

## 2. Upstream drift

- The remote is `up` (storytold/effectcraft, push disabled). `git rev-list --count kit..up/main` = **1**. The one
  commit is `01a61a946`, which only adds `.github/workflows/notify-services.yml`, so it doesn't conflict.
  `up/main..kit` = 717 commits.
- The rejoin was merge `c5bbfebbb` (upstream `bfe6878d6`, 2026-11-26). It brought in 196 upstream commits from
  `563fea658` (11-22), and its own diff touched 399 files.
- **The plugin patch against upstream**: 557 files, +75k/-12k lines. It **modifies 199 and deletes 33 upstream
  files**:
  - deletes upstream's whole `crates/helper-host` (video helper, 13 files), `crates/engine/src/system/library.rs`
    (1,431 lines, the Plug-in Library), upstream's `crates/plugin` wasmi files, `examples/plugin-catalog` and
    `examples/plugins/posterize-bands`
  - modified files by area: ui-egui 61, engine 38, render 14, gpu 11, effects 11, project 9, packaging 14, host 6,
    cli 5
- **Overlap with upstream churn** (files upstream changed in the last window that the patch also touches): 104.
  ui-egui/src 32, engine 9, render 7, helper-host 7 (modify/delete conflicts), project 2, gpu 2, automation 2.
  Biggest: `gpu/src/context.rs` (+296), `effects/src/lib.rs` (+244), `render/src/pipeline.rs` (+225),
  `render/src/cache.rs` (+132), `ui-egui/panels/viewers.rs` (+124), `color_picker.rs` (+123),
  `app/viewer_frames.rs` (+100), `dock.rs` (+94), `render/fx_host.rs` (+93), `engine/cmd/prop.rs` (+74).
- **Cost of staying merged**: upstream is active in video (#778 series, helper-host) and GPU/render. Every helper-host
  change is a modify/delete conflict, because the fork deleted a crate upstream still ships. Every gpu/context and
  render/cache change conflicts with plugin counters and keys. Expect a 1 to 2 day rejoin per week of upstream work.
- **Not all of the patch is plugin work.** Commits such as "Key a layer's input only by the effects it runs",
  "Region footage rows grow by…", "Viewer-frame tests run on CPU and forced GPU", the colour-picker eyedropper fixes
  and `cache_bench` are general render/UI work. They inflate the patch and should go upstream as their own PRs.

### Making the plugin patch smaller (upstream touch points)

1. Keep `crates/helper-host` and `library.rs` (don't delete them). Gate the old paths off at runtime instead. This
   removes all 33 modify/delete conflicts.
2. Upstream the generic engine seams as small PRs: `Session::{plugin_commands, plugin_hooks, user_presets,
   set_plugin_items, plugin_writes, window_attached, project_closed}` (`engine/src/lib.rs` +42/-37),
   `effects::dynamic` (one registry for any runtime-registered effect), the `plugins_before_{save,export}` hook calls,
   `Project::{plugins, plugin_refs, plugin_data}` and `Layer::plugin_data` (project crate), and
   `FootageSource::cancel` / `EffectHost::cancel` (render/fx_host.rs +93).
3. Upstream the GPU counters (`kit-gpumeasure`'s `counters.rs`) and the render-cache keying for dynamic effects
   (`cache/value_hash.rs`, `cache/dependencies.rs`) as general features.
4. In ui-egui, keep plugin code in its own files (`plugin_view`, `plugin_store`, `plugin_tools`, overlay) and reduce
   the edits to shared files to one-line dispatches: `dock_ui.rs` (`PanelKind::Plugin`), `menus/invoke.rs:198-216`,
   `app/frame.rs:208-557` (about 8 call sites), `effect_controls/rows.rs:737-775`, `panel.rs:200-234`,
   `native_menu.rs`, `menus/shortcuts.rs`, `workspace_state/legacy.rs` (numeric panel id migration).
5. Send the unrelated render/UI work above upstream separately.

## 3. Integration bugs

### 3.1 Hooks: writers that skip the export and save hooks
- `cmd/lottie.rs:9` `file.exportLottie`, `cmd/aep.rs:104` `file.exportAep`, `cmd/blender.rs`/`camera_cmds.rs:60`
  `camera.exportBlender`, `essential.exportTemplate`, `file_more.rs:424` `file.collectFiles`, and
  `app_more.rs:153` `file.saveCopyAsXml` never call `plugins_before_export`. Lottie, the essential template, the
  XML copy and `saveCopy` go through `refuse_export` + `Session::write_output`. AEP (`aep.rs:130`) and Blender
  (`blender.rs:132`) call `services.write_file` directly, without even the output guard. `file_more.rs:117`
  `file.saveCopy` calls neither hook.
- Failure: a "Watermark Guard" plugin that vetoes exports without a watermark blocks a PNG render but lets the same
  comp out as Lottie, AEP or an XML copy.
- Fix: put the hook inside `Session::write_output`/`write_output_with`, and make AEP and Blender use them. Then the
  output guard and the plugin hook have one entry point that a new writer can't skip (and AEP and Blender also get
  the protected-path guard they lack today).

### 3.2 Save and load of plugin identity
- `settings/session_settings.rs:399,408` (autosave) and `app_more.rs:156` (`saveCopyAsXml`) serialise
  `s.project` directly. They skip `file.rs:file_text`, which fills `plugins`/`plugin_refs` (`file.rs:114-120`).
- Failure: add a plugin effect to a new project, crash before the first save, recover the autosave, and open it
  where the plugin isn't installed. `missing_owner` can't name the plugin (no `PluginUse`, no saved ref).
  `render_refusal` prints the bare effect id, and the Effect Controls placeholder shows no plugin name and has no
  working "Find plugin".
- Fix: route every project serialisation through one `Session::file_project()` that records the identity.
- `plugin_refs.rs:31` always writes `digest: None`, so "different build, same version" can't be detected.

### 3.3 Undo
- `manage.rs:518-529` `refresh_session` runs `session.edit("Update Plug-in Effects", ...)` whenever the effect
  generation changes, including on a background store poll (`pump` -> `poll_store`, every 1 s).
- Failure: the user turns a plugin off in the launcher. EC records an undo step the user never made and marks the
  project dirty. Ctrl-Z then reverts the upgrade, and the project points at param layouts of a plugin that is gone.
- It also runs `effect_bounds` for every layer on the UI thread for each generation bump (`session/edit.rs:279-283`).
  If `script_ui.render_host` is set the edit fails and the upgrade is silently skipped (only `log::warn`).
- Fix: apply effect upgrades as a non-undoable migration (no history entry), and only to layers whose effect owner
  changed.
- `panels.rs:198-232` `Gesture::admits` only checks for a concurrent edit when the request is a button press
  (`pressed`). A command gesture (`command_gesture`, `keeps_own`) during which a panel lane also edits gets split.
  `fold` sees `joined == false` and records the label again, so one plugin command can leave two undo steps.

### 3.4 Threads and lanes
- `panels.rs:73-84` `run_now`: headless `plugin.run`/`plugin.press` (CLI, MCP and the control channel when no GUI)
  blocks the session thread until the plugin command returns, up to `Limits::work` = 60 s of plugin time plus any
  host waits. Nothing can cancel it, because the `asking` Arc lives for the whole call and the session that would
  flip `project_closed` is the blocked one.
- `manage.rs:1047-1056` `wait_for_tasks` (`plugin.tasks {wait:true}`) busy-polls at 2 ms on the session thread for
  up to 600 s by default. Over the control channel in the GUI this freezes the window.
- `manage.rs:178-248` `Inner::start` runs `Plugin::open` (about 100 ms cold per wasm plugin, and helper start for
  native) while holding the global `Plugins` mutex. Panel workers call `Bound::check` -> `plugins().get()` on every
  host call (`panels.rs:131`), and `effect_owner`/`plugin_param` run per Effect Controls row per frame
  (`rows.rs:770`). A store change that restarts several plugins stalls every plugin worker and the UI for the whole
  reload.
- `gate.rs:343` `SessionHost::frame` renders a full comp frame synchronously on the session thread when a plugin
  *command* asks for one (`Remote::frame` correctly renders on the worker). `frame_job`/`source_job` take no cancel
  flag, so a 16k frame keeps rendering after its panel closes (`panels.rs:307-312` checks only afterwards).

### 3.5 Cancellation
- `effects.rs:590-592`: on `PluginError::Cancelled` the padded, partly written `buf` is returned. It isn't cached
  (`pipeline.rs:209` `cache_to_keep`), so that is fine today. But the contract depends on every caller checking
  `called_off`, and the GPU path has no equivalent (`fx_plugin::apply` never reads `EffectHost::cancel`).
- `effects.rs:517-531` `layout()`/`staged_layout()`: `.unwrap_or_default()` silently swallows a failed or trapped `Layout` call. The
  default layout then drives padding and the CPU render, and the error never reaches `loaded.report`, so Effect
  Controls shows nothing.

### 3.6 GPU/CPU path choice
- `gpu/src/effects.rs:13-18` `supports()` doesn't consult `gpu_stopped` or `plugin_declined`.
- Failure: a plugin whose WGSL hits its loop cap once (`fx_plugin.rs:22-25`) declines on every frame afterwards. Each
  frame records the GPU chain up to it, returns `None`, and the whole frame re-renders on the CPU, so the GPU work is
  wasted on every frame and playback is slower than pure CPU.
- `gpu_stopped` is a `OnceLock`, so one transient failure (device hiccup) pins the effect to the CPU for the session.
- `effects.rs:594-600` then reports "on the GPU: …" as a render error on every CPU render, so Effect Controls shows
  an error banner although the frame rendered correctly.
- `effects.rs:73-81` / `dynamic.rs:157-163` `default_plan_runs_on_gpu`: GPU eligibility is probed once with
  *default params at 256x256*. An effect whose plan differs by params (CPU pass for one mode) is judged on the
  default. `mark_gpu_planned` is sticky, so a later CPU-only plan is still marked GPU, and that also costs a decline
  plus a full CPU re-render.
- `effects.rs:117-136` `stamp_folders` stops after 256 entries in arbitrary `read_dir` order. A plugin data folder
  with more files gets a stamp that changes between scans with no file change (cache churn), or misses a real change
  (stale cache).

### 3.7 Keyboard focus
- `plugin_view.rs:312` forwards typed text only when `app.ui.focused == kind`. Floating plugin panels (opened with
  `floating: true` from the manager's Open settings, `plugin_store.rs:200`) depend on `ui.focused` being set for
  floats, which no code here shows. `key_target` (`plugin_view.rs:322-336`) rejects keys when any egui widget
  outside the panel's automation elements has focus. Plugin widgets drawn by `craft_plugin_ui` without automation
  ids would make the panel's own chords dead. There is no test for Tab/Shift-Tab into or out of a docked plugin
  panel, or Escape out of a plugin form (IMPROVE #10 is still todo).
- The manager's consent window (`ext-manager/src/ui.rs:321`) has no Escape handling and no initial focus.

### 3.8 Packaging of the helper
- The kit finds the helper as `current_exe().with_file_name("craft-plugin-helper")` (cx `runtime/helper.rs:203`).
  The Arch nightly moves it to `bin/.effectcraft-nightly/` (`nightly-arch-tar.sh:16`), and the renamed
  `effectcraft-nightly-cli` in `bin/` has no helper, so native plugins fail in the nightly CLI. Known, but nothing
  guards it.
- `CRAFT_PLUGIN_HELPER` is honoured in release builds (`helper.rs:201`). Any environment can point native plugins at
  an unsandboxed binary. Make it a debug or test-only override.
- The `package` CI job proves the lookup by copying the *test binary* beside the helper
  (`pluginkit.yml:64-69`), not by running `bin/effectcraft-cli`. The macOS, Flatpak, nfpm and Nix packaging paths
  never ran (FOLLOWUPS).

### 3.9 Kit pin
- Cargo.toml uses a `branch = "kit"` dependency with a lock at a3dd698. A routine `cargo update` moves EC onto the
  store.json layout it cannot read. The launcher on a newer kit converts the shared suite store, and that conversion
  "deletes old files only after store.json commits" (cx `385b2a2`). After that, EC at a3dd698 sees no per-app
  `state.json` and every plugin falls back to NeedsApproval. Pin a `rev` and land `kit-store2` together with the
  launcher bump.

## 4. UI work left

Manager defects, with root causes in cx `crates/ext-manager/src/ui.rs` at a3dd698:

| Defect | Cause | Fix |
|---|---|---|
| Uneven Discover cards | `card()` uses `ui.group` sized to its content (`ui.rs:187`) | `set_min_width(ui.available_width())` or a fixed-column grid |
| Empty permission reason ("document.read:") | details and consent print `p.id: p.reason`, and reason is empty for catalogue/manifest rows (`ui.rs:266-268`, `329-331`) | fall back to `Permission::summary()` (EC already has it: `manage.rs:410`) |
| "Permissions shown before install" on every card | `permissions_known == false` for every catalogue row (`ui.rs:197`), because the catalogue index has no permissions (FOLLOWUPS) | put permissions in the signed index, or hide the line instead of showing filler |
| No Turn on in installed details | `Scope::App { .. } => {}` draws nothing (`ui.rs:276`), and EC always opens with `Scope::App` (`plugin_store.rs:35`) | draw the Turn on/off toggle for the single app |
| Tier and version as plain text | `badge()` is a small coloured label (`ui.rs:81-84`) | icon plus text, without colour as the only signal (AGENTS rule 21) |

Windowed items not yet checked, with what is likely broken from reading the code:
- **Plugin effect in Effect Controls**: standard params map through `declare`, so they should work. Custom rows
  re-query `plugin_param` (global mutex) per row per frame. The row height is cached per uid
  (`rows.rs:763`), so the first frame after a reload draws at the old height. A GPU decline shows as a permanent
  error banner (3.6).
- **Docked plugin panel**: keyboard entry depends on `ui.focused` (3.7). The numeric panel-id migration is only
  exercised by `workspace_state/tests.rs`.
- **Missing-plugin placeholder**: correct for saved projects, wrong after autosave recovery or an XML copy (3.2).
  The "Find plugin" action opens Discover with `Action::Find`, but the catalogue has no permissions, so the card is
  the filler one.
- **Keyboard**: the manager cards and details have no automation ids or focus order. The kit manager draws plain
  `ui.button`s, so it is reachable by Tab but not addressable by automation, and the AGENTS rule 21 accessibility
  tree is unchecked.

## 5. Test and CI gaps

Not covered:
- writers without hooks (3.1), autosave and XML-copy identity (3.2), the undo step from a store poll (3.3)
- a GPU decline loop and per-frame re-render (3.6), a `Layout` error surfacing (3.5)
- `plugin.tasks wait` and headless `plugin.run` blocking (3.4)
- a floating plugin panel's keyboard (3.7)
- a real `bin/effectcraft-cli` from a package running a native plugin (3.8)
- the 13 reference plugins built against the hosted kit revision (section 0)
- `cargo update` safety of the branch pin (3.9)
- manager UI kittests in EC scope (Turn on, permissions text)

Flaky-looking tests:
- `crates/plugin/tests/it/render.rs:119`: a 600 ms sleep that depends on `STAMP_LIFETIME` = 500 ms
  (`effects.rs:23`).
- `crates/plugin/src/panels.rs:1071-1093`: a frame-budget test with 20 ms sleeps inside jobs on the global
  `FORWARDED` queue.
- `tests/it/panels.rs:22,100,490,645`: loops of 5,000 x 2 ms polls. Also 452 (50 ms), 471 (200 ms) and 555 (1,000 ms)
  hold-file timers used to order threads.
- `tests/it/trust.rs:90`: a 40-step delay sweep racing a rename against `reload`. It's deliberate, but its outcome
  depends on timing.
- `tests/it/controls.rs:40`, `viewer.rs:24`: 1 to 2 ms poll loops.
- `plugin_view/glide_tests.rs:47,88`: 500 and 400 `harness.step()` loops with sleeps.
- `ui_locked_color` 5 ms retry (FOLLOWUPS).
- The adapter suite runs under `cargo test`, not nextest, in the `tests` job (`pluginkit.yml:80`), with
  process-global `PLUGINS`, so test order can matter.

Targeted CI jobs missing:
1. `kit-pin`: fail when Cargo.toml uses `branch =` or when the reference plugins' kit source or revision differs from
   the workspace's (extend `kit-rev --check` to compare repo URL and rev, not just agreement).
2. `package-run`: run `bin/effectcraft-cli` from the unpacked tarball to render a native fixture, and do the same on
   macos-latest for the .app helper and sandbox-exec.
3. `hooks`: one engine test that runs every file-writing command (path param) with a vetoing stub hook and asserts
   nothing was written (census-style, like `gate.rs` `census`).
4. `ui-plugin` on macOS: a kittest partition with the plugin UI tests (the sandbox and keyboard differ there).
5. `cross-app-store`: the launcher at cx `kit` writes the store, EC reads it.
6. Adapter tests under nextest with a slow-timeout, like the UI job.

## 6. Ranked fixes and additions

| # | Fix | Size | Check that proves it |
|---|---|---|---|
| 1 | Pin the kit by `rev`, land `kit-store2` with the launcher bump, and make the reference plugins depend on the same kit repo and rev (extend `kit-rev --check`) | M | `kit-rev --check` fails on a branch pin or on a plugin pinned to another repo or rev; store e2e with the launcher at the same rev |
| 2 | Call the export hook from `Session::write_output*`; move AEP and Blender onto it; call the save hook in `saveCopy` | S | census test: every writer command vetoed by a stub hook (Lottie, AEP, Blender, XML, collect, template) |
| 3 | One `Session::file_project()` used by save, saveCopy, saveCopyAsXml and autosave, so plugin identity is always recorded | S | autosave a project with a plugin effect, uninstall the plugin, open the autosave: the placeholder names the plugin and `render_refusal` lists it |
| 4 | Effect upgrade on a store change becomes a non-undoable migration of only the affected layers | S | store poll that stops a plugin: `history.undo` length and `dirty` unchanged |
| 5 | `supports()` excludes effects with `gpu_stopped` or declined; `gpu_stopped` becomes a resettable state; GPU-decline notes go to the log or status, not `render_errors` | M | after one loop-cap decline, the next frame records no GPU work (counters from gpumeasure) and Effect Controls shows no error |
| 6 | Surface `Layout` call errors through `loaded.report` | S | probe effect whose layout traps: Effect Controls shows the error |
| 7 | Don't hold the `Plugins` lock while opening plugins (build outside, swap in) | M | test: a worker's `Bound::check` returns within 10 ms while a reload of 5 plugins runs |
| 8 | `plugin.tasks wait` and headless `plugin.run` time out with an error instead of blocking; cancel through `project_closed` | S | CLI test with a 1 s timeout returns the timeout error |
| 9 | Manager UI: Turn on/off in `Scope::App` details, permission summary fallback, full-width cards, tier icon, hide "shown before install" filler | S | ext-manager kittests: details for an installed, disabled plugin has a "Turn on" button; consent text holds no "id:" with an empty reason |
| 10 | Plugin panel keyboard: floating focus, Tab/Shift-Tab, Escape, automation ids for manager rows (IMPROVE #10) | M | kittest: Tab into a docked and a floating plugin panel, type, Escape out; accessibility tree names each control |
| 11 | Extract the generic lifecycle, forwarding, wgpu executor and value mapping into the kit (section 1) | L | a second minimal host (a test app in cx) renders the probe effect and opens a panel with under 2k lines of adapter |
| 12 | Upstream the generic engine seams and non-plugin render/UI work; stop deleting `helper-host`/`library.rs` | L | `git diff --name-status up/main kit` shows 0 deletions and under 100 modified upstream files |
| 13 | `CRAFT_PLUGIN_HELPER` override only in debug and test builds | S | release-build test: the variable is ignored |
| 14 | Replace sleeps in the listed tests with events or condvars; run adapter tests under nextest | M | the suite passes 20 times under `nextest --retries 0` on CI |
| 15 | `stamp_folders`: deterministic order, and report "too many files" instead of truncating | S | unit test: 300 files, touch file #299, the stamp changes; no change, no stamp change |

## 7. Reviews of the unlanded branches

### kit-prooffix (d1e999766): approve after two fixes

What it does: the f32::MAX WGSL literal (`3.4028234663852886e38` is the shortest f64 form of f32::MAX, so it is
exact); the GL test skips when the platform compiles no GL backend; e2e compares 19 stored frames;
`CLI=`/`PROFILE=`; xtask honours `CARGO_TARGET_DIR`, with one shared `plugins/target`; the check crates are relocked
and CI enforces it.

Blocking:
1. `plugins/e2e.sh` `golden()` uses `xtask plugin render --compare`. That renders through the kit's `TestPlugin`
   harness (`xtask/src/plugin/look.rs:123-129`), not through EffectCraft's renderer, yet it is labelled "Plugins end
   to end". The app-path check in `render()` (e2e.sh, `cmp -s` plain vs effect) only proves "the frame changed", for
   2 plugins. Either render the goldens through `effectcraft-cli render-frame` or rename the step, so the proof isn't
   overstated.
2. The lock-freshness step (`pluginkit.yml` +5 lines) checks only `plugins/*/check/Cargo.toml`. The 13 plugin crates
   themselves pin `craft-libs-plugin-beta` rev 9b93c99 (`plugins/*/Cargo.toml:12`), a different repo from the
   workspace kit. `relock-checks.py` hardcodes `KIT = …craft-extensions-plugin-beta?branch=kit` (`relock-checks.py:7`),
   so the plugins that matter are never checked or moved. Extend the check to every `plugins/*/Cargo.toml`, or record
   why the plugins stay on the old SDK.

Non-blocking:
- `xtask/src/plugin/mod.rs:100-106`: plugins outside the repo (`cargo xtask plugin ~/mine`) now build into
  `<repo>/plugins/target`, and two plugins with the same `[lib]` name overwrite each other's
  `release/<name>.wasm` there. Add a name-collision check, or key the output by plugin id.
- `goldens.sh` is sourced, not executed, so a typo in a flag fails late. Fine.
- `lib.sh` builds the CLI only when `CLI` is unset, so a provided `CLI` with no helper beside it is silently used.

### kit-gpumeasure (0d5e96138): request changes (one blocking)

What it does: replaces `Transfers` with a macro-generated `Counters` (uploads, readbacks, buffers, uniforms,
dispatches, draws, pipelines, modules, plugin passes, layer copies); the `gpu_bench` example (two 1080p stacks, three
warm frames, CPU parity within 1/255, FNV digest of the GPU f32 bits); a `gpu-bench` CI job on ubuntu-24.04 lavapipe
with `bench/gpu-baseline.json`.

Blocking:
1. `crates/plugin/examples/gpu_bench.rs` `check()` fails on an exact `pixels` digest of raw GPU f32 bits
   (`if expected["pixels"] != case["pixels"]`). Lavapipe output changes with Mesa updates on the runner image, so the
   job will fail with no regression. The CPU-parity check (`worst > TOLERANCE`) already guards correctness. Make the
   digest informational, or compare quantised 8-bit pixels.

Should fix:
- A fall back to the CPU is only a "note" when counters *fall* (`check()`: `now < was` prints a note). If a plugin
  effect silently moves to the CPU, `plugin_passes` 2 -> 0 passes in the mixed stack, which also dispatches for
  Levels. Uploads and readbacks rise and catch it today, but assert `plugin_passes > 0` per case explicitly.
- `context.rs` `yuv_pipe`: counts one module and one pipeline before `YuvPipe::new` builds an unknown number. Count
  inside `YuvPipe::new`.
- `context.rs` `without_kernel` (test helper) gets fresh counters, which is fine, but `GpuContext::counters()` docs
  should say derived contexts count separately.
- The job takes up to 90 minutes in a debug build. Use `--release` for the example; the counters don't depend on the
  profile.
- `docs/gpu-bench.md` tells people to accept a run by copying the artifact. Require the PR to state which counter
  moved and why (the doc says so; make it a checklist line in the PR template).
