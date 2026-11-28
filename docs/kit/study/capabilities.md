# Study 1128: what the Craft plugin kit lets authors do, and what is missing

Date 2026-11-28. Read-only study. Code: cx `kit` 319c6e6, ec `kit` 5b4ce23ce, unlanded cx `kit-caps2` ed6bd8e.
No cargo, tests or CI were run for this study; every "tested" below means a test exists in the tree and the
status docs or CI notes say it passed, not that I ran it.

Legend: **works** = implemented on both kit and EffectCraft (EC) sides with a test in the tree; **partial** =
implemented with a real limitation; **missing** = no API.

## 0. The docs, checked

- `docs/kit/STATUS.md` says "commands with arguments". Plugin commands take **no arguments**:
  `CommandFn = Box<dyn Fn() -> Result<()>>` (`cx/crates/plugin-sdk/src/plugin.rs:52`) and
  `Call::Command { command }` (`wire.rs:23`). Only the opposite direction (plugin calling an app command,
  `host::command(id, params)`, `host.rs:29`) takes arguments. Context-menu commands (`Context::Layers`,
  `wire.rs:1417`) therefore don't know which layer was clicked unless they ask the app.
- `capabilities.md` (localisation) lists the labels that can be `@key`. Correct for contributions, but
  form fields (also `Param`s) and every label inside a panel are **not** localised (see 2.3).
- `authoring.md` is accurate for `craft-ext`, but EffectCraft ships a second, richer toolchain
  (`cargo xtask plugin new/render/check/dev/bench`, `ec/docs/plugin-quickstart.md:21-29`), and the long author
  guides (`ec/docs/plugin-sdk.md` 1404 lines, `plugin-reference.md` 1226, `plugin-cookbook.md` 694) live in
  the app repo, not the kit. An outside author is pointed at `craft-ext`, which has no `render`, `dev` or `bench`.
- `kit-caps2`'s doc section says the host "groups the changes with the triggering edit and skips supervision
  for dependent writes, playback, and undo or redo". None of that exists: the EC side was never started
  (`notes/caps2.md`). The doc describes planned behaviour as done.
- `cx/AGENTS.md` says `ext-core` holds the "package manifest"; it doesn't (`ext-core/src/lib.rs` has catalogue,
  id, palette, signature, text, tier, version). The plugin manifest v2 is `plugin-sdk/src/manifest.rs`.
- `ec/plugins/README.md` has two `## Ember`, `## Curves` and `## Retro` sections (lines 59/159, 75/177, 81/189).

## 1. Capability map

### 1.1 Effects

| Capability | State | Evidence |
|---|---|---|
| Params: slider (soft range, log, percent), angle, checkbox, popup, point, point3, colour, text, custom, layer, mask, gradient, curve(s), button | works | `ParamKind` `wire.rs:482-541`; typed reads via `params!` `typed.rs:376`; compile-time type mismatch messages `typed.rs:245+` |
| Integer / stepped slider, enum popup by stable id, file/font/asset param, 2D size, angle with turns, string list | missing | no `ParamKind` variant; popups are stored as an **index** (`typed.rs:262`), so reordering options silently changes saved projects |
| Param groups, `visible_when` / `enabled_when` (one condition, numbers/checkbox only) | works | `wire.rs:456-480`, `check_conditions` `wire.rs:558` |
| Param supervision (one param drives others) and value-to-text | partial, unlanded | `kit-caps2` only, kit side; EC side not started (section 5) |
| Keyframes: values arrive already interpolated; read other times with `cx.at(t)`, `ParamsAt`, `reads_param_history` | works | `effect.rs:239-250` |
| Read or write keyframes, custom interpolation, expressions | missing in the SDK | only via `host::command` + `document.write` into app commands (app-specific ids, untyped JSON) |
| Time: `time`, `comp_time`, `frame_rate`, `time_dependent` | works | `RenderCx` `wire.rs:684` |
| Other frames of the source: `cx.source_at`, `plan.source_at`, `reads_other_frames` | works | `effect.rs:218`, `wire.rs:1021`, `MAX_SOURCE_FRAMES = 4` `wire.rs:904` |
| Time-stretched layers in `Cx::at` | partial (likely bug) | `effect.rs:241` assumes layer time and comp time move 1:1 (section 4) |
| Multiple inputs: layer params (`cx.layer`, `layer_at`, `plan.layer`), placement matrix | works | `effect.rs:210-216,264-269` |
| Aux channels (depth, normal, uv, object/material id, coverage, background, named) | works | `Channel` `wire.rs:279`, `cx.aux` `effect.rs:226`, gate `gate.rs:63` |
| 3D: comp camera, lights, focus, `LayerPlacement`, GPU draw passes with vertex/index/instance buffers and depth | works | `Scene` `wire.rs:1728`, `PlanPass::draw` `wire.rs:1279-1336`, `plugins/forge-3d` |
| Masks | partial | `MaskPath { name, points, closed, inverted }` `wire.rs:1720`: no feather, expansion, opacity, mode or Bézier tangents |
| ROI / smart render (layout, input rect, padding, bands, `drawn`) | works | `Effect::layout/input` `effect.rs:18-28`, `Layout` `wire.rs:796` |
| CPU / GPU from one plan, 21 host kernels, fusion | works | `HostKernel` `kernels.rs:25`, STATUS bench |
| Float / linear working space | partial | `RenderCx.float`, `.linear` booleans only; no colour-space id, no OCIO-style transform query |
| Transitions (A/B + progress) | missing | no call or spec field; STATUS "What's left" 5 |
| Two outputs / multi-output | missing | `Rendered` is one frame `wire.rs:778` |
| Audio effects (change what plays) | missing | `ec/docs/plugin-capabilities.md:59` |
| Generators | works | `Layout::ignores_input` `wire.rs:852`, fixture `size` |
| Identity skip | works | `identity_when` `wire.rs:405-434` |
| Presets (bundled per effect, manifest `contributes.presets`, user presets shared across apps) | works | `wire.rs:436`, `manifest.rs:55`, ec `plugin/src/presets.rs` |
| State migration (`version`, `Effect::migrate`) | works | `effect.rs:45`, `Call::Migrate` |
| Per-instance memo across frames (`remember/recall`) | works | `effect.rs:231-237` |
| Shared compute cache across instances | missing | STATUS "What's left" 5 |
| GPU device-lost fallback | missing | IMPROVE #14 |

### 1.2 UI

| Capability | State | Evidence |
|---|---|---|
| Panels: side, bottom, float, status, bar; sizes; multiple instances; help URL; keys | works | `PanelSpec` `wire.rs:1363`, `Plugin::panel_each` `plugin.rs:130` |
| Widgets: ~35 kinds (label, button, slider, number, text, popup, colour, row/column/group, canvas, image, scroll, collapsing, tabs, progress, tooltip, grid, drag source/target, virtual list with rename/reorder/sort, menu, split, curve, gradient, frame preview) | works | `Widget` `wire.rs:2061-2248`, renderer `plugin-ui/src/panel.rs` |
| Forms in a modal dialog (Param kinds as fields, 64 max) | works | `Form` `wire.rs:1501`, `plugin-ui/src/form.rs` |
| Effect-controls custom widgets | works | `Effect::controls` `effect.rs:31`, `plugins/curves` |
| Viewer overlays with draggable handles | works | `Effect::overlay/drag` `effect.rs:41-43` |
| Viewer tools with pen pressure/tilt, option bar panel | works | `Tool` `viewer.rs:261`, `ToolEventKind` `viewer.rs:206`, `plugin-ui/src/pen.rs` |
| Keyboard: panel key chords, command shortcuts, Tab/Escape in forms and lists | partial | panel `keys` validated (`wire.rs:227`), command `shortcut` **never validated** (section 4); IMPROVE #10 (whole-panel keyboard and screen-reader test) is todo |
| Accessibility | partial | roles/labels on controls, lists, canvas (`plugin-ui/src/controls.rs:49-329`, `list.rs:219-550`, `panel.rs:389`); `Widget::Name`, `Widget::Focus`; no live-region API for plugin announcements, no description/role for canvas contents beyond "Canvas" |
| Theme tokens for plugin paint | works | `Paint` → `Theme` `plugin-ui/src/lib.rs:39` |
| Native-looking icons | partial | fixed `ICONS` list of 58 names (`wire.rs:1423`), else a letter; custom SVG icons not possible |

### 1.3 App integration

| Capability | State | Evidence |
|---|---|---|
| Commands: menu path, context (layers, timeline, viewer), toolbar, icon, shortcut, enable/check state | works | `CommandSpec` `wire.rs:1401`, `host::command_state` `host.rs:115` |
| Commands with arguments / invoked with the clicked target | missing | `plugin.rs:53` |
| Calling app commands (automation) | works, untyped | `host::command(id, Value)`; permission via `Host::access` `gate.rs:57`; ids are EC strings, not part of the kit API |
| Hooks: before save, before export | works (EC gaps) | `HookKind` `wire.rs:38`; FOLLOWUPS: export hooks not called for timeline pre-render and frame export |
| Other hooks (after open, before close, after render, import, project upgrade) | missing | only two `HookKind`s |
| Events: selection, time, comp, project, edit (to panels and controls) | works | `AppEvent` `wire.rs:1873`, `Topic` `wire.rs:1863` |
| Timers (>=16 ms) | works | `Timer` `wire.rs:1896` |
| Tasks with progress and cancel | works | `Plugin::task`, `host::start/task/cancel` `host.rs:60-71` |
| Rendered frames and audio samples (read) | works | `host::frame`, `host::audio` `host.rs:73-91`, refused during render (`gate.rs:8-13`) |
| Settings page | works | manifest `settings` names a panel; **not validated** against panel ids (section 4) |
| Localisation of contribution labels | works | `localise` `wire.rs:138`, `plugin-host/src/locale.rs` |
| Localisation of panel text, form fields, notices, veto reasons, overlays | missing | panels go through the *app's* `Host::tr` (`plugin-ui/src/lib.rs:62`), not the plugin's table; forms `form.rs:22` print `param.name` raw so `@key` shows literally; plugins cannot read the locale |
| Clipboard text | works | `Permission::Clipboard` |
| Drag and drop files/items/data into panels | works | `Dropped`, `Drag` `wire.rs:2011-2024` |
| Importers, exporters as first-class format handlers, decoders | missing (by decision) | STATUS item 11 |
| Network | missing for wasm (by design) | only native plugins; `Permission` has no network entry `manifest.rs:91` |

### 1.4 Data

| Capability | State | Evidence |
|---|---|---|
| Plugin data folder (`Root::Data`), bundle files (`Root::Bundle`) | works | `host::read_file/write_file/list_files` |
| User files: picked via dialog (no permission) or any (files.read/write) | works | `gate.rs:36-38,58-60` |
| Project data, per layer data, own-layer data in render | works, small | `Place` `wire.rs:1573`; 64 keys, 256 KiB/value, **4 MiB per plugin** (`wire.rs:1566-1569`): too small for long tracks or caches |
| Host cache (memo) and uploaded images | works | `host::cache_*`, `upload_image` (8192 px side) |
| Typed storage / schema versioning for data | missing | raw bytes only |
| Undo integration for plugin data writes | unknown on kit; app-defined | `Host::set_data` has no transaction concept |

## 2. Gaps against other plugin systems

Compared by public documentation knowledge, not by reading their source.

| System | What it has that the kit lacks | Plugins blocked |
|---|---|---|
| After Effects SDK | transitions; param supervision and value display (caps2, unlanded); arbitrary/custom data params with interpolation; layer checkout at arbitrary time (kit has it); 3D-aware "camera/lights" (kit has); AEGP project/keyframe/stream API (kit only has untyped app commands); smart-render pre-render data handoff; "effect that outputs to a second layer" via AEGP; menu commands with context | Shot transitions (wipes, glitch transitions), Duik-style rigs that need a typed keyframe API, expression helpers |
| OpenFX | Transition context, multiple clip inputs with declared contexts, pixel aspect, fielding, **instance changed** callback (= supervision), **interact** overlays (kit has), parametric params (curves, kit has), host colour management (OCIO), multi-plane/multi-output clips, image effect "sequence render begin/end" | A colour pipeline plugin that respects the project colour space; a keyer that outputs both matte and despilled image; denoise that needs sequence begin/end to warm a model |
| DaVinci Resolve (OFX + DCTL + Fuse) | DCTL: tiny shader-only effect files with no build step; Fuse: scriptable tool with inputs/outputs graph, multiple outputs; OFX colour-space metadata | "Write a look in 20 lines without Rust": kit has `EffectSpec::shader(wgsl)` (`wire.rs:389`) but still needs a Rust crate and wasm build; no shader-only bundle |
| Nuke NDK / Blink | Multiple inputs and multi-channel (named layers/channels, arbitrary channel sets) through the graph, deep data, planar access, Blink kernels written once for CPU+GPU | Multi-pass CG comp tools (beauty + AOV recombine) only partly possible through aux; deep compositing impossible |
| Blender add-ons | Full scripting of the data model (typed RNA properties, operators with undo, custom properties on any object), panels anywhere, keymaps, handlers for load/save/frame change, i18n tables used for all UI text | Rigging/animation helpers, batch-renamers, scene-generation tools need a typed document API with undo, not string commands |
| Figma plugins | Typed document API with change notifications, plugin data on any node (`setPluginData`), relaunch buttons, network via declared allowed domains, UI in an iframe with message passing | Asset/stock browsers and collaboration tools need declared network access for sandboxed plugins; per-node data has a 4 MiB total cap here |
| VS Code extensions | Activation events (lazy load), contribution points declared in the manifest (not discovered by running code), commands with arguments, configuration schema with typed settings UI, localisation bundle for all strings, engine-version range, extension dependencies, telemetry opt-out, testing harness documented | Settings: kit has no typed settings schema (only "open this panel"); extensions that extend other extensions (no plugin-to-plugin API) |

Gaps that block real plugins people would want to write (ranked by demand):

1. **Transitions** (A/B clips + progress): every editing-oriented effects pack (wipes, zoom/glitch transitions,
   light leaks). Missing.
2. **Typed document API with undo** (layers, properties, keyframes): Duik/Overlord/Motion Tools-style animation
   tools, keyframe easing editors, auto-rigging. Today: untyped `host::command` strings that are EC-specific,
   so one plugin cannot target two Craft apps.
3. **Param supervision and value-to-text**: any effect with a mode switch that reshapes its UI (e.g. a glow
   with "Simple/Advanced"), unit display ("3 px", "45°", "1/48 s"). Half done on `kit-caps2`.
4. **Multi-output / matte + image**: keyers, roto tools that output matte plus premult, depth generators.
5. **Mask detail** (feather, expansion, Bézier tangents, mode): stroke and saber-style plugins draw polylines
   only; feathered mask-driven effects cannot match the app.
6. **Sandboxed network with declared domains**: stock/asset browsers, cloud AI upscalers, licence checks
   currently require the native path (10x slower, user approval per version).
7. **Plugin-wide localisation**: any non-English market; panel UI cannot be translated by the plugin.
8. **Bigger project data** (4 MiB cap): trackers with long shots, planar tracks, roto shapes.
9. **Audio effects**: no plugin can change what a layer plays.

## 3. Author experience

### API sharp edges
- Silent defaults: `Cx::f/bool/text/list` return `0`/`false`/`""` for a misspelt or wrong-kind id
  (`effect.rs:118-195`). `params!` avoids this for typed fields, but the raw API, used in docs, does not.
- Popups are indices; no stable option ids (`typed.rs:262`), so reordering options breaks saved projects and
  presets. `Is::Equals(f64)` for popups compares an index as a float.
- Builder modifiers that follow the wrong item `panic!` (`plugin.rs:90-99`), inside `OnceLock::get_or_init`
  (`lib.rs:91`). In wasm this traps on the first call (describe), so the author sees a load failure, not a
  build error. A typed builder (`.panel(..)` returns a `PanelBuilder`) would make it a compile error.
- Commands get no arguments and no context; tasks get untyped `serde_json::Value`.
- Two naming schemes for keys: panels `.keys(&[..])` validated with `is_chord`; commands `.shortcut("..")`
  unvalidated. The SDK's own test uses `"ctrl+t"` (`plugin.rs:584`), which `is_chord` rejects.
- Error type is `Error(pub String)` everywhere; no error kinds for host calls except `FileError`.
- Untagged `Value` (`wire.rs:675`): a gradient, list or bool is distinguished only by shape.
- Effect ids must be `[a-z0-9-_]` (`plugin-host/src/plugin.rs:134`), but panel, command, task and tool ids are
  not checked at all, and duplicate effect/panel/command ids across a plugin are not rejected (`find` takes
  the first, `plugin.rs:403`).
- Popup default index and slider default are not checked against options/range (`typed.rs:207-241`).

### Missing docs
- 418 `pub fn` in `craft-plugin`, ~84 doc comments, none in `effect.rs`, `host.rs`, `ui.rs`, `viewer.rs`,
  `kernels.rs`. `cargo doc` for the SDK is nearly empty. The repo's no-comment rule conflicts with rustdoc for a
  public SDK; an explicit exception for `pub` items of `craft-plugin` (or generated reference from the
  guides) is needed.
- The guides live in EC (`ec/docs/plugin-*.md`, ~5,100 lines) and reference `cargo xtask plugin`, not
  `craft-ext`. The kit's own `authoring.md` is 45 lines.
- The Rust test harness (`craft_plugin_host::testing::TestPlugin`, `testing.rs:461-624`: render with time,
  scale, masks, aux, layers; commands, tasks, tools, panels) is not mentioned in `authoring.md`, and the `new`
  template has no `#[test]`.

### Build / pack / check friction
- `craft-ext new` pins `craft-plugin` to `git ... branch = "kit"` on a personal fork (`cli/src/new.rs:17`):
  not reproducible, floats with every kit push, and will break existing plugins at the first API change.
  Should be a version or `rev`.
- New plugins get `com.example.<name>`; `check` doesn't warn that it's a placeholder.
- `check` fixtures cannot set `time`, `scale`, `float`, masks, aux, or a different image per layer param
  (`cli/src/fixture.rs:11-18`) even though the harness supports all of them (`testing.rs:679-760`). Time
  effects, generators that animate, and multi-input effects can't have fixtures. Comparison is 8-bit only.
- `check` refuses native-only plugins ("check needs a WASM entry", `check.rs:21`).
- No `craft-ext dev` (live reload into a running app), `render`, `bench`, `publish`; EC's xtask has the first
  three. Two toolchains, one source of truth missing.
- No manifest linter for: unused permissions, `reasons` coverage (it does check keys), `settings` naming a
  real panel, `help`/`changes` files present.

### Versioning and ABI
Four independent version numbers: `ABI = 1` (`wire.rs:10`, checked at load, `runtime/wasm.rs:98`), manifest
`api` (`manifest.rs:11`, author-declared), `ui_level` (`wire.rs:109`, from the SDK at describe), and per-effect
`version` (state migration). The JSON wire is additive: new `Call`/`HostCall` variants and `#[serde(default)]`
fields.

How API 3 will meet API 2 plugins today:
- An API-3 host sends new `Call`s only when the plugin declared the matching flag (hooks, `supervises`,
  `format`) — good pattern, so old plugins never see unknown calls.
- A new-SDK plugin on an old host: the host ignores unknown spec fields (`Contributions` has no
  `deny_unknown_fields`), so a plugin relying on, say, supervision silently loses it; new `HostCall`s fail
  with a serde "unknown variant" string at runtime.
- The only gate is the manifest `api`, which the author types. Nothing ties it to the SDK the module was built
  with: a plugin built with an API-3 SDK whose `plugin.json` still says `"api": 2` loads on an API-2 host and
  fails at the first new call. `craft-ext new` writes `API` from the CLI's own SDK, but the Cargo dep floats.

Fix: the SDK reports its `api` in `Contributions` (describe), the host refuses `sdk_api > API`, and `check`
fails when `plugin.json`'s `api` is lower than the SDK's. Replace `ui_level` with the same number. Keep a
per-capability flag (as caps2 does) so a host can drop a call it does not know with a clear warning.

## 4. Bugs

1. **caps2: supervision and parsing discard the fitted value.** `param_changed` calls
   `target.fit(value.clone())` and throws away the result (`kit-caps2:crates/plugin-host/src/plugin.rs`,
   `ParamChange::Set` arm), and `parse_value` does the same then returns the raw `value`. `fit` clamps a
   slider (`typed.rs:126`). Scenario: radius slider 0..10, the plugin answers `Set { radius: 13 }` or the user
   types "13 px": the host returns 13, not 10. The branch's own test asserts 13 survives
   (`tests/it/main.rs`, `supervised_params_round_trip...`), so the test locks the bug in. The docs say "the
   host fits a successful parsed value to the active bounds".
2. **caps2: `Range` is not stored, so "active bounds" don't exist.** The host validates `Range` (finite,
   ordered, Slider only) but keeps no state; later `Set`/`parse_value` fit against the declared range. A
   `Range` wider than the declared one is accepted but then every value outside the declared range is clamped
   (once bug 1 is fixed) or accepted unchecked (today). `Range` on a `Percent` param is rejected.
3. **caps2: formatting failures are cached forever.** `format_value` caches `None` from a timeout or a plugin
   error (`formatted_values.insert(key, text.clone())`). Scenario: the first call times out under load; that
   value shows the default text until 256 other values evict the cache or the plugin reloads.
4. **caps2: Angle/Percent `Set` accepts NaN/inf.** `fit` passes `Value::Number(n)` unchanged for Percent and
   Angle (`typed.rs:127`); `param_changed` has no finiteness check except for `Range`.
5. **Form labels show `@key`.** `plugin-ui/src/form.rs:22,57,86` draw `param.name` and options raw; forms are
   never localised (`serve.rs:384` passes `form` straight to `Host::form`). Scenario: a plugin that follows
   `capabilities.md` and names a form field `"@glow.amount"` shows the literal "@glow.amount".
6. **Command shortcuts are not validated.** `PanelSpec::check` validates `keys` (`wire.rs:227`), nothing checks
   `CommandSpec.shortcut`. Scenario: `.shortcut("ctrl+t")` (as in `plugin.rs:584`) passes `check` and is
   silently not bound (or bound differently) by the app.
7. **`manifest.settings` is not checked against panel ids** (only stored, `ext-manager/src/store.rs:361`).
   Scenario: `"settings": "glow-settings"` with a panel named `settings`: the manager offers "Open settings",
   which fails at click time.
8. **Duplicate contribution ids accepted.** `Contributions::check` (`wire.rs:117`) does not reject two effects,
   panels, commands or tools with one id; `find_effect` (`plugin.rs:403`) and the command lookup take the
   first. Scenario: copy-pasting an effect and forgetting to change `spec().id` makes the second effect
   unreachable, while its params UI still shows.
9. **Popup default / preset index unchecked.** `Param::popup("m", "M", &["a","b"], 5)` and a preset with
   `m = 7` pass `check_bounded`; `fit` truncates but never bounds (`typed.rs:128`). EC clamps silently at
   `ec/crates/plugin/src/effects.rs:203`, so the user gets the last option with no warning.
10. **`Cx::at` ignores time-stretch (plausible).** `cx.comp_time += layer_time - cx.time` (`effect.rs:241`)
    assumes 1:1 layer/comp time. Scenario: a layer stretched to 200%; an echo effect calls `cx.at(t + 1)` then
    `cx.layer_at(p, cx.comp_time)` and samples the other layer 1 s later in comp time instead of 2 s.
    Needs a host check of how EC maps stretched time before calling it confirmed.
11. **Builder misuse panics at load, not build.** `misplaced` (`plugin.rs:90`) panics inside the `export!`
    `OnceLock` init; in wasm every call traps. Not memory-unsafe, but it turns an API misuse into a runtime load
    failure with a trap message.

(EC-side bugs from the plugin survey are in section 6.)

## 5. kit-caps2: state and how to finish

State: one commit 37c7e80 plus a merge of `kit` (ed6bd8e); 6 `kit` commits behind (319c6e6). Kit side adds
`Call::ParamChanged/FormatValue/ParseValue`, `ParamChange { Set, Show, Hide, Enable, Disable, Range }`,
`Param::supervises()/format()`, `#[supervises]/#[format]` in `params!`, host methods
`Plugin::param_changed/format_value/parse_value` with an interactive deadline, a 256-entry format cache, and a
probe test. Notes say local check and a kit CI run (46106498049) passed. `kit-caps` (8d98df2) is an empty WIP
(Cargo.lock only) and can be deleted.

Left to do, in order:
1. Fix bugs 1-4: use `fit`'s output; reject non-finite numbers; do not cache failures (cache only `Some`); allow
   `Range` on `Percent`; state that `Range` must lie inside the declared range (or make the host hold an
   active-range map per instance and fit against it — simpler to forbid widening).
2. Validate at describe time: `supervises`/`format` only on value-carrying kinds (not `Button`, `Layer`), and
   `Set` targets only params of the same effect that are not the supervisor itself (prevents loops).
3. Define precedence with `visible_when`/`enabled_when` (declarative first, supervision overrides per instance)
   and say it in one place.
4. Give `param_changed` the instance id (`Call::ParamChanged` has none): Show/Hide/Range are per instance in the
   docs but the call cannot tell instances apart, so a plugin cannot keep per-instance supervision state.
5. Merge `kit`, rerun the scoped kit checks.
6. EC side (the bulk): call `param_changed` after a user edit inside the property edit transaction; apply
   changes as one undo step; skip on dependent writes, playback, undo/redo, keyframe interpolation; persist
   per-instance visibility/enabled/range in the project (or recompute on load by calling the supervisor);
   show `format_value` text in Effect Controls and the timeline, parse typed text through `parse_value`;
   automation commands must be able to set a supervised param and get the same dependent changes.
7. Tests that prove it: EC kittest editing a supervised checkbox shows/hides the dependent row and one undo
   restores both; a project saved with a hidden param reloads hidden; a typed "13 px" on a 0..10 slider
   becomes 10; formatting timeout falls back and recovers on the next frame; automation `property.set` on
   the supervisor triggers the same changes.
8. GPU-loss fallback (also on caps2's plan): separate branch; not started on the kit side.

## 6. Reference plugins and the EffectCraft host side

Survey of all 13 plugins in `ec/plugins/` plus the EC `Host` implementations. Delegated to a sub-agent; I
re-checked: hooks get an empty host (`ec/crates/plugin/src/hooks.rs:6-8`), Time Warp's speed formula
(`plugins/timewarp/src/lib.rs:25`), Pulse's three separate writes (`plugins/pulse/src/analyse.rs:83,85,94`), and
`engine.batch` `$N` references (`ec/crates/engine/src/cmd/batch.rs:1-3`). Other items are the sub-agent's
reading, marked where unverified.

### 6.1 What authors worked around (recurring)
1. **No typed popups, integers or seeds**: magic popup indices (lumen-glow `settings.rs:76-81`, plasma-beam
   `lib.rs:41`, timewarp); counts and seeds as float sliders cast to `u32` (halo `spec.rs:53,62-66`, generate
   `field.rs:19-20`, ember, forge-3d).
2. **No `EffectSpec::defaults()`**: the "default params from spec" test helper is copied five times
   (lumen-glow `settings.rs:117-137`, halo, plasma-beam twice, ember).
3. **No typed document/keyframe API**: hand-written serde for `layer.tree`, `keys.info`, `comp.info`, `prop.*`
   (glide `selection.rs:45-78`, curves `presets.rs:85-90`, tracker `panel.rs:84-129`, pulse `panel.rs:32`).
   Tracker reads its own effect's params via the display name path `effects/Track and Stabilise/min`
   (`tracker/src/panel.rs:84`): breaks with two instances, a rename or a translation.
4. **Undocumented `engine.batch` `$N` references**, so document writes become several undo steps and can leave
   orphans: Pulse (3 steps, orphan null on failure), Curves preset apply (2 steps, `presets.rs:96-100`),
   Cookbook Pin tool (`pin.rs:8-12`).
5. **Rust/WGSL uniform layout by hand**: halo 48 floats + 6 ints by index constants (`flare.rs:6-47`), retro
   `crt.rs`, forge-3d `lib.rs:107-115`; WGSL re-implements `craft_plugin::math` (`halo.wgsl`).
6. **No CPU/GPU parity harness or bundle-building test helper**: three hand-rolled harnesses (halo `check/`,
   retro `check/`, ember `harness/`), manifests rewritten with `sed`/string replace (ember
   `harness/mod.rs:41`, retro `bench.sh`), ~100 lines of EC profiles copied into halo's check crate.
7. **Common image helpers reinvented**: blur, bilinear, luma, mat4, noise, hash in 3+ plugins. Curves copies the
   SDK spline (`curves/src/curve.rs:58-83` vs `plugin-sdk/src/curve.rs:16-45`) because SDK curves are fixed at
   4 channels.
8. **Nothing carries layout results to render**: halo fetches the occlusion layer in both `layout` and every
   band's `render` (`lib.rs:24,35`); curves rebuilds tables per band.
9. **Panels get no initial app state**: events only on change (`plugin-host/src/panel.rs:262-265`), so Tracker
   says "select the layer" when opened with one selected; Cookbook Follow shows 0 layers. Commands can't reach
   panel state (Glide's global `static Mutex`, `shared.rs:5`).
10. **No layer picker param for panels/tasks**: Pulse asks the user to type the audio layer's name
    (`panel.rs:82`).

Unused by every reference plugin: localisation, forms, `pick_file`, clipboard, project data, aux channels,
`designer`, `migrate`, hooks. These are the least proven parts of the API.

### 6.2 Plugin bugs (EC repo)
- Time Warp: source frame is `time * speed * rate` (`timewarp/src/lib.rs:25`), not the integral of speed; a
  keyframed Speed jumps instead of ramping. `frame_rate.max(1.0)` hides a zero rate.
- Pulse: `AudioRequest` has no comp (`wire.rs:1474`), EC uses the active comp per call; switching comps during
  analysis mixes audio from two comps (sub-agent, `gate.rs:483`). Three undo steps (above).
- Glide: `keys.interpolation {continuous:false}` with no target clears flags on every selected key, including
  keys Glide reports as skipped (`glide/src/apply.rs:109-121`, sub-agent).
- Ember: when `param_history()` is `None` (expressions present) the checkpoint key is `None`, so every frame
  simulates from 0: quadratic cost (`ember/src/lib.rs:57-62,105-108`, sub-agent). README stale.
- Forge 3D: `cache_put` failure ignored but keys returned, so the draw names missing cache entries
  (`forge-3d/src/lib.rs:24`); cache keys unversioned (unverified staleness after update).
- Curves: failed thumbnail upload retried for all 12 every UI frame (`presets.rs:122-126`); per-instance control
  state never pruned (`lib.rs:26,49`).
- Cookbook posterize pass ignores `origin[0]` (`cookbook/src/kernel.rs:34-36`, unverified whether a pass band
  can start off column 0); measure task hard-codes 10 fps (`measure.rs:8`).
- Lumen Glow: padding capped at 4096 (`MAX_PADDING`, `wire.rs:869`) cuts very large glows.

### 6.3 EffectCraft host gaps
- Hooks run with an empty `Host` (`ec/crates/plugin/src/hooks.rs:6-8`): a before-export hook cannot read the
  project or run a read command, so "refuse GIF if the comp uses alpha" is impossible.
- Export paths that never ask plugins (sub-agent): `file.exportLottie`, `file.exportAep`,
  `essential.exportTemplate`, `camera.exportBlender`, `view.exportGuides`, control-channel `render.frame`,
  automation `render_output`. Save hook skipped by `saveCopy`, `saveCopyAsXml`, autosave.
- Overlay context hard-codes `scale 1, offset 0, float false, linear false` (`ec/crates/plugin/src/viewer.rs:72-84`):
  overlays disagree with the render at reduced preview resolution.
- Forms only open from panels; `plugin.run` passes `forms=false` (`panels.rs:77`), so a command can't open a
  form although the kit gate allows forms from commands (`gate.rs:28-29`).
- Effects get no comp duration or work area, no keyframe easing, masks as polylines only.
- CLI never sets the plugin locale (`plugin/src/locale.rs` called only from the GUI), so headless renders show
  English labels in logs/automation.

## 7. Ranked additions and fixes

Size S < 1 day, M 1-3 days, L > 3 days. Each has the check that proves it.

| # | Item | Size | Proof |
|---|---|---|---|
| 1 | Fix caps2 bugs 1-4 (use `fit` output, finite numbers, don't cache failures, Range rules, instance id in `ParamChanged`), merge `kit`, land the kit side | S | probe test: `Set 13` on 0..10 returns 10; typed "13 px" parses to 10; first format call fails then succeeds on the next call; NaN `Set` rejected |
| 2 | Tie manifest `api` to the SDK: SDK reports its api in describe; host refuses newer; `check` fails when `plugin.json` api < SDK api | S | host test loads a module whose describe says api 3 under API 2 and gets a clear refusal; CLI test |
| 3 | Contribution validation in `Contributions::check`: duplicate ids, plain ids for panels/commands/tasks/tools, command `shortcut` through `is_chord`, popup default/preset index in range, slider default in range, manifest `settings` names a panel | S | one table-driven test per rule in `plugin-sdk`; `craft-ext check` reports the contribution id |
| 4 | Hooks get a read-only document host in EC; ask hooks on every export path (Lottie, AEP, template, Blender, guides, control `render.frame`, automation `render_output`) through one choke point | M | EC test: a vetoing probe stops each export command; a hook reads `comp.info` |
| 5 | Pin `craft-plugin` by version/rev in `craft-ext new`; publish the SDK version | S | author CI job builds the template against the pinned rev offline from a vendored cache |
| 6 | Finish caps2 on the EC side (section 5 step 6) | L | kittest: supervised checkbox shows/hides a row, one undo restores both; save/reload keeps state; automation path triggers same changes |
| 7 | Typed popups (`Param::choice` with stable string ids, saved by id) and integer/seed params (`Param::int`, `Param::seed`) with `params!` enum support | M | migration test: old index-saved project loads to the right id; reordering options keeps projects; seed survives duplicate |
| 8 | Commands with typed arguments and invocation context (clicked layers/keys), and forms from commands in EC | M | probe command receives the right-clicked layer ids; EC `plugin.run` opens a form |
| 9 | Typed document API over the app commands in the SDK (`doc::layers()`, `doc::keys(..)`, `doc::batch(|b| ..)` with `$N` handled), one undo step per call | L | rewrite Pulse/Curves/Cookbook Pin writes to one batch each; undo test shows one step and no orphan on failure |
| 10 | Plugin-wide localisation: `@key` resolved in forms, panel widgets, notices, veto reasons, overlay text; `host::locale()`; reload panels, not the plugin, on locale change | M | kittest renders a form and a panel in `de` from the plugin's table; running task survives a language switch |
| 11 | Panels get current app state on open (synthesise one event per subscribed topic) | S | kit panel test: subscribe to Selection with a selection present, first call sees it |
| 12 | Author test kit: `EffectSpec::defaults()`, `craft_plugin_host::testing::Bundle::build(dir)`, CPU/GPU parity helper, fixture fields `time`, `scale`, `float`, per-layer images, masks | M | delete the five copied default builders and the three harnesses in EC plugins; fixtures for timewarp and ember pass |
| 13 | One toolchain: move `xtask plugin render/dev/bench` into `craft-ext`, make EC's xtask call it; move author guides into the kit repo | M | author CI job runs `craft-ext render` and `craft-ext dev` against a headless EC |
| 14 | Rustdoc for every `pub` item in `craft-plugin` (needs an explicit exception to the no-comment rule for public SDK docs), `#![warn(missing_docs)]` | M | `cargo doc` with `-D missing-docs` in CI |
| 15 | Typed uniform blocks shared by Rust and WGSL (`#[derive(Uniforms)]` emits the WGSL struct) | M | halo/retro/forge drop index constants; layout test compares generated WGSL with the Rust offsets |
| 16 | Overlay context with real scale/offset/linear in EC | S | EC test: overlay handle position at 50% preview equals the render's |
| 17 | Transitions (A/B + progress, `EffectSpec::transition()`) | L | probe crossfade renders midpoint = 50/50 mix; EC timeline applies it between clips |
| 18 | Multi-output effects (named outputs: matte + image) | L | probe keyer writes two outputs; EC exposes the second as a layer source |
| 19 | Mask detail: Bézier tangents, feather, expansion, mode, opacity | M | probe reads a feathered mask; plasma-beam follows curves without polyline artefacts |
| 20 | Larger project data (per-plugin quota configurable, chunked values) | S | tracker stores a 10,000-frame track |
| 21 | Sandboxed network with declared domains and a permission | L | wasm probe fetches only from its declared host; refused elsewhere |
| 22 | Fix reference plugin bugs: timewarp speed integral, pulse comp binding + one batch, glide targeted interpolation, ember history-less key, forge cache_put, curves retry loop | M | per-plugin tests named in 6.2 |
| 23 | Shared compute cache, GPU device-lost CPU fallback (caps2 plan) | L | EC test drops the device mid-render and gets CPU output |
| 24 | Typed builder (`.panel()` returns `PanelBuilder`) so misplaced modifiers are compile errors | S | compile-fail test (trybuild) |

### How to finish kit-caps2
1. Delete `kit-caps` (empty WIP).
2. On `kit-caps2`: fix bugs 1-4 in section 4; add instance id to `Call::ParamChanged`; validate flags at describe
   (only value-carrying kinds; `Set` may not target the supervisor); forbid `Range` outside the declared range;
   correct the doc section so it describes only what the kit does and links the EC behaviour as pending.
3. Merge `kit` (6 commits), run the kit's scoped checks, targeted CI, review, land.
4. EC branch: wire `param_changed` into the property edit transaction (one undo step, skip on
   dependent writes/playback/undo/interpolation), persist per-instance show/enable/range, show `format_value`
   text and parse typed input, make the automation set path go through the same code. Prove with the tests in
   section 5 step 7.
5. GPU-loss fallback as its own branch afterwards.
