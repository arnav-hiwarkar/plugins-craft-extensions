> **STOP LINE (owner, 2026-11-28 10:05): finish the units in flight, start no new units, then pause for a status review.**

# Kit build (2026-11-27)

This file is the plan and the rules for the plugin kit build. Every worker reads it first. It lives on archbox at
`/home/ash/projects/plugin-beta/build-1127/BUILD.md` and in craft-extensions at `docs/kit/BUILD.md`.

## Goal

Finish the plugin system base for EffectCraft:
- the kit (SDK, host, egui painter) moved into craft-extensions;
- EffectCraft rejoined with upstream main, on the new dock UI;
- native plugins run only in a helper process;
- a small set of missing capabilities;
- an author CLI;
- a signed store with a manager in EffectCraft and in the Craft Launcher.

Other apps, importers and exporters, file types, AI models, audio, web runtime and TUF come later. Write them in
your notes file, don't build them.

The engine is Wasmtime with compiled wasm. Not wasmi.

## Repos and branches (archbox, `B=/home/ash/projects/plugin-beta/build-1127`)

| Dir | Repo (Forgejo `forgejo:ash/<name>`, GitHub `arnav-hiwarkar/<name>`) | Integration branch | Upstream (read-only remote `up`) |
|---|---|---|---|
| `$B/ec` | effectcraft-pluginkit | `kit` (made by the rejoin unit from `pluginkit` + `up/main`) | storytold/effectcraft |
| `$B/cx` | craft-extensions-plugin-beta | `kit` (from `up/main`) | storytold/craft-extensions |
| `$B/launcher` | craft-launcher-plugin-beta | `kit` (from `up/main`) | storytold/craft-launcher |
| `$B/catalog` | craft-plugins | `main` | none |

The kit crates leave craft-libs. EffectCraft uses upstream craft-libs pins, the same as upstream EffectCraft, and
gets the kit from craft-extensions:

```toml
craft-plugin = { git = "https://github.com/arnav-hiwarkar/craft-extensions-plugin-beta", branch = "kit" }
```

Run `cargo update -p craft-plugin -p craft-plugin-host -p craft-plugin-ui` (through `$B/bin/cargo`) to pick up
landed kit changes. A kit change reaches EffectCraft only after it lands on cx `kit`, which pushes to GitHub.

## Tools (use these, not raw commands)

- `$B/bin/wt <repo> <unit> [base]` makes or reuses your worktree `$B/wt/<repo>-<unit>` on branch `kit-<unit>`.
  Work only there. The base defaults to `kit`.
- `$B/bin/cargo ...` is the only way to run cargo. It takes a machine-wide lock, uses `-j 4`, and a target dir
  shared per repo. Other agents share the machine (8 cores, 7 GB). Always pass `-p <crate>`. Allowed:
  `check`, `clippy`, `nextest run`, `test` on named crates, `fmt`. Never a whole-workspace build, never
  `--release`, never a wasm build of all plugins.
- `$B/bin/land <repo> kit-<unit>` merges your branch into `kit` and pushes it to Forgejo and GitHub, under a lock.
  If it says LAND FAILED, merge `forgejo/kit` into your branch in your worktree, fix, check, and land again.

## Rules (standing orders)

1. Commit as you go. Every commit message ends with `[skip ci]` and the line
   `Co-Authored-By: <your model name> <noreply@anthropic.com>` (Claude) or `Co-Authored-By: <your model name> <noreply@openai.com>` (GPT).
   Commit author is already set per repo. No secrets, keys, binaries, `target/` or caches in commits.
2. Never push to storytold, never open PRs or issues, never message anyone. Push only through `bin/land`, or
   `git push forgejo kit-<unit>` to save work. Never force-push. Never rebase shared branches.
3. No code comments, except `// SAFETY:` on `unsafe` blocks and `///` doc comments on public items. The code is the
   proof. `unsafe` is allowed only where needed (helper process, OS sandbox, OS pen hooks, shared memory), each block
   with a `// SAFETY:` line.
4. Don't launch windowed apps, `osascript`, or screen capture. Use kittest and unit tests.
5. Keep it small. Prefer deleting and reusing over adding. Reuse code from any of the repos and PRs freely. No
   credits or attribution lines for reused code.
6. Tests call the code the way users do and assert literal values. A test must fail if the feature is removed.
7. Done means: your scoped `check` and `nextest` pass, the branch is landed, and you reported. Don't run CI.
8. If something outside your scope is broken: fix it if it is a few lines, otherwise write it in your notes file.
9. Notes go in `$B/notes/<unit>.md`: what you did, what you deferred, open problems. Short lines.
10. Plugins get no network. The store downloads with the system `curl`, never with an HTTP crate in the app.

## Target design

### Crates in craft-extensions (`$B/cx/crates/`)

| Dir | Package | Job |
|---|---|---|
| `plugin-sdk` | `craft-plugin` | Wire types, manifest, SDK for authors. serde only. Builds for wasm32. |
| `plugin-macros` | `craft-plugin-macros` | `#[derive(Params)]`. Re-exported by `craft-plugin` behind feature `derive`. |
| `plugin-host` | `craft-plugin-host` | Wasmtime runtime, plans, kernels, panels, registry, helper client. |
| `plugin-helper` | `craft-plugin-helper` | The helper binary. The only place native plugin code is loaded. |
| `plugin-ui` | `craft-plugin-ui` | egui painter for plugin panels, forms and controls. |
| `ext-core` | `craft-ext-core` | Ids, versions, tiers, the signed index types and signature check. No wasmtime. |
| `ext-store` | `craft-ext-store` | The suite store on disk. The kit's `Registry`, `Bundle` and `package` move here from `craft-plugin-host`, keyed per app. Revocations, user presets. No wasmtime, so the launcher can use it. |
| `ext-market` | `craft-ext-market` | Catalogue client: fetch with `curl`, verify signature, cache, download, update check. |
| `ext-manager` | `craft-ext-manager` | Toolkit-free manager model, plus an egui view behind feature `ui`. Used by apps and the launcher. |
| `cli` | `craft-ext-cli` (binary `craft-ext`) | Author commands (`new`, `build`, `pack`, `check`) and store commands (`index sign/verify`, `install`, `list`). |

The package names `craft-plugin*` stay as they are for now.

### One manifest: `plugin.json`, version 2

`craft_plugin::Manifest` is the only manifest. The store, the host and the CLI all use it. All new fields default,
so every v1 `plugin.json` still parses.

```rust
pub const API: u32 = 2;

pub struct Manifest {
    pub id: String,                 // reverse-DNS, e.g. "io.github.alice.glow"
    pub name: String,
    pub version: String,            // semver
    pub author: String,
    pub description: String,
    pub entry: Entry,
    pub contributes: Contributes,
    pub permissions: BTreeSet<Permission>,
    // new in v2, all #[serde(default)]
    pub api: u32,                                 // 0 means 1; the host refuses api > API
    pub apps: BTreeMap<String, String>,           // app id -> semver range, e.g. {"effectcraft": ">=0.9"}; empty = any app
    pub reasons: BTreeMap<Permission, String>,    // why each permission is asked; shown in the consent sheet
    pub license: String,                          // SPDX expression
    pub source: String,                           // public source repo URL
    pub help: Option<String>,                     // bundle path of a Markdown help page
    pub changes: Option<String>,                  // bundle path of a Markdown change log
    pub strings: BTreeMap<String, String>,        // locale -> bundle path of a JSON {key: text} table
    pub settings: Option<String>,                 // id of one of the plugin's panels, shown as its settings page
}
```

`Manifest::validate` checks: id shape, semver version, every `apps` value parses as a semver range, every
`reasons` key is in `permissions`, every `help`/`changes`/`strings` path is a safe relative path. The host checks
`supports(app_id, app_version)` before loading.

### New capabilities (kit)

1. **Hooks.** A plugin lists `hooks: Vec<HookKind>` in its contributions, where `HookKind` is `BeforeSave` or
   `BeforeExport`. The host calls `Call::Hook { kind, path }`, and the plugin replies
   `HookReply::Continue` or `HookReply::Veto { reason }`. A veto stops an export. A save always continues and shows
   the reason as a notice. Host API: `Plugin::hook(&mut self, host, kind, path) -> Result<HookReply, PluginError>`.
2. **Identity skip.** `EffectSpec.identity: Vec<IdentityRule>` with `IdentityRule { when: BTreeMap<String, Value> }`.
   When every param named in one rule equals its value, the host passes the input through and never calls the
   plugin. Host API: `EffectSpec::is_identity(&ParamValues) -> bool`.
3. **Saved identity.** `PluginRef { plugin: String, item: String, version: String }` is what an app saves in a
   project for each plugin effect, panel or data blob. `MissingPolicy` per kind: an effect passes its input
   through, a panel or tool is hidden, plugin data is kept unchanged. Projects always open and save without loss.
4. **Localisation.** A label may be `"@key"`. On load the host replaces each `@key` in the plugin's contributions
   with the text for the app's locale, falling back to `en`, then to the key.
5. **Settings page.** `Manifest.settings` names a panel. Managers show an "Open settings" action that asks the app
   to open that panel as a floating panel.
6. **Help and changes.** The manager shows the bundle's `help` and `changes` Markdown files as plain text.
7. **Shared presets.** `craft_ext_store::presets` keeps user presets for every app in one place:
   `<suite>/presets/<plugin-id>/<effect-id>/<name>.json`, a JSON map of param id to `craft_plugin::Value`.
   `list`, `save`, `delete`, `load`. Bundled presets (`Contributes.presets`) are read-only and listed first.

Commands with arguments and app events already exist. Don't add them again.

### Helper process

- Native plugins (`Entry.native`) never load in the app process. `libloading` is removed from `craft-plugin-host`.
- The host starts one `craft-plugin-helper` process per native plugin, found next to the app's executable or at
  `CRAFT_PLUGIN_HELPER`. Calls go over a Unix socket (named pipe on Windows later) with the same `Call`/`HostCall`
  messages the wasm runtime uses. Pixels go through shared memory.
- A call that runs past its time limit kills the helper. The plugin is marked crashed and restarts on the next
  call, at most 3 times, then it is quarantined.
- Sandbox: macOS `sandbox-exec` profile (no network, writes only to the plugin's data folder); Linux user and
  network namespaces plus landlock. Windows and wasm-in-helper come later.
- The prototype is in `/home/ash/projects/plugin-beta/study-1127/context/pluginkit/kit/helper-proto`, with the
  design in the EffectCraft fork at `docs/plugin-helper.md`.

### Store and marketplace

- **Package.** One `.craftplugin` zip per release: `plugin.json` at the root plus the files it names. `craft-ext pack`
  makes it deterministic (sorted entries, fixed times). The bundle digest is the sha256 of the sorted file table.
- **Suite store.** The kit's `Registry` (install, approve bound to bundle digest, disable, quarantine, recover, run
  marker) and `Bundle` and `package::unpack` move from `craft-plugin-host` into `craft-ext-store`. `craft-plugin-host`
  re-exports them, so app code keeps compiling. `Registry::open(suite_root, app_id)`: bundles install once into
  `<suite>/store/<id>/<version>/`; consents (enabled version, grants, unsandboxed) are per app in
  `<suite>/apps/<app_id>/state.json`. Install enables nothing. Enable asks for consent in each app. A new version that
  asks for more permissions waits for consent again (the existing `Refusal::Wider`). The previous version stays until
  the new one is enabled, so rollback is one action. Keep the good parts of upstream ext-store (`location.rs` for the
  suite folder, defensive unpack limits, atomic install) and delete what duplicates the kit. Upstream ext-core's own
  `manifest.rs` is replaced by `craft_plugin::Manifest`.
- **Catalogue.** The `craft-plugins` repo builds `dist/index.json` and `dist/index.json.sig`, an ed25519 signature
  over the exact bytes. The client pins the public keys, refuses a lower `serial` than its cached one, refuses an
  expired index, and keeps the last good index for offline use. Each release pins url, sha256 and size. Downloads
  are from the author's GitHub Releases through the system `curl`.
- **Revocations** are in the signed index: `warn`, `block` (no new installs or enables) and `disable` (turned off
  in every app). Checked at install, enable and load.
- **Tiers.** Vendors by numeric GitHub id, tier `official`, `verified` or `community`.
- **Manager.** `craft_ext_manager::Model` takes `Action`s and returns `Effect`s; the app or launcher carries out the
  effects (download, open panel, restart plugin). Tabs: Discover, Installed, Updates, Problems. A details view shows
  permissions with reasons, help, changes, settings. The egui view is one function, `ui::show(&mut Model, ui)`.
  Scope is one app (`Scope::App("effectcraft")`) or all installed apps (`Scope::Suite`, the launcher).
- **Later (notes only):** TUF with 2-of-3 root keys, build attestations, two-maintainer review for native.

### EffectCraft

- Rejoined with upstream main. Plugin panels live in upstream's `DockArea<PanelKind>` as
  `PanelKind::Plugin(PanelId)`, where `PanelId` is an interned id saved as the string `plugin.<id>.<panel>[#inst]`.
  Forms open through `DialogHost`. Keys route through the runtime.
- Upstream's own plugin systems (wasmi effect plugins, the Plug-in Library, helper-host plugins) stay removed. Our
  kit and store replace them. ExtendScript-style scripts stay.
- A Plugins menu: Find plugins, Manage plugins, Report a problem. The manager window replaces `plugin_manager.rs`.
- Projects save `PluginRef`s. A missing plugin shows a placeholder on its layer and an action to find it in the store.
- The macOS pen hook may keep its `unsafe` blocks with `// SAFETY:` lines.

### Craft Launcher

A Plugins tab shows the manager with `Scope::Suite` over the same suite store. It installs once and lets the user
enable per app.

## Units

| Wave | Unit | Repo | Depends on |
|---|---|---|---|
| 1 | `move`: kit crates into craft-extensions | cx | none |
| 1 | `rejoin`: EffectCraft onto upstream main and the dock UI | ec | none (switches kit deps once `move` lands) |
| 2 | `caps`: manifest v2, hooks, identity skip, saved identity, localisation | cx | move |
| 2 | `helper`: helper process, sandbox, remove libloading | cx | move |
| 2 | `store`: ext-core, ext-store, ext-market, presets, store CLI | cx | move, caps (manifest) |
| 2 | `sdk`: derive(Params), typed errors, author CLI | cx | move |
| 3 | `manager`: manager model and egui view | cx | store |
| 3 | `ec-caps`: EffectCraft uses caps and helper, saved identity, missing placeholders | ec | rejoin, caps, helper |
| 3 | `ec-store`: Plugins menu and manager window in EffectCraft | ec | rejoin, manager |
| 3 | `launcher`: Plugins tab | launcher | manager |
| 4 | reviews and fixes | all | all |

## Decisions after the design review (these override anything above)

1. **Ownership of shared files.** `caps` owns `plugin-sdk/src/{manifest.rs,wire.rs,effect.rs}` and `Permission`.
   `helper` owns `plugin-host/src/runtime/*` and `plugin.rs`. `store` owns `registry.rs`, `package.rs` and their move.
   `sdk` owns `crates/cli` and only touches `plugin-sdk/src/typed.rs`. Root `Cargo.toml`/`Cargo.lock` conflicts are
   expected at land time: keep both sides' entries.
2. **No proc-macro crate.** `params!` already exists (`plugin-sdk/src/typed.rs`). Extend it if a reference plugin
   needs more; no `derive(Params)`, no `plugin-macros` crate. No typed-error change in `plugin-host`.
3. **Registry.** Keep one directory per plugin id (no side-by-side versions; rollback = reinstall the previous
   release from the download cache). Layout: bundles `<suite>/plugins/<id>/`, per-app consents
   `<suite>/apps/<app_id>/state.json`, plus `<suite>/generation` (a counter bumped on every change, so a running app
   reloads when the launcher changed something). New constructor `Registry::for_app(suite_root, app_id)`;
   `Registry::open(root)` keeps working as today so EffectCraft compiles until `ec-store` switches it. Make
   `install_root` and `Bundle::entry_if_unchanged` public. Data-only bundles may still auto-approve.
4. **Sandbox paths are explicit.** The runtime must not guess the protected folders from path shape. The registry
   gives `protected_paths()` (the suite `apps/` folder, `generation`, every other plugin's folder), and the runtime
   denies plugin file access to them. A plugin can never write `state.json`.
5. **Two digests.** `archive_sha256` is the sha256 of the downloaded `.craftplugin` file (catalogue pin, download
   check). `bundle_digest` is the existing unpacked file-table digest (consent). Deterministic packing is nice, not
   needed for trust.
6. **Catalogue format is the real one.** Use the existing `craft-plugins` format (`dist/index.json` with serial,
   expires, vendors, `packages[].file_sha256` -> `dist/packages/<id>.json` with releases) and port the earlier
   working code from craft-extensions branch `plugin-beta`
   (`/home/ash/projects/plugin-beta/study-1127/work/cx-plugin-beta`): `ext-core` catalogue types and
   `TRUSTED_KEYS`, `ext-store` catalogue and fetch, `ext-cli` keygen and sign, `ext-manager`. Swap ureq for `curl`.
   Add only `api` and `apps` to release entries. Delete upstream ext-core `index.rs` and `manifest.rs` and anything
   that only they use.
7. **Hooks and localisation keys live in the runtime `Contributions`** returned by describe (`wire.rs`), not in the
   manifest `Contributes` (which has `deny_unknown_fields`). Manifest v2 fields stay on `Manifest` itself.
8. **Helper, smaller.** One Unix socket per helper. One call at a time. Pixels sent inline on the socket (shared
   memory later). Host calls from the plugin are proxied back during a call. Kill on deadline, restart up to 3
   times, then quarantine. Sandbox: macOS spawns through `sandbox-exec -p <profile>`; Linux uses landlock plus
   `unshare` of the network namespace when available. No unsafe outside the helper crate. `craft-plugin-helper`
   is a library with `pub fn main()`; each app ships a two-line bin crate that calls it (Cargo won't build bins
   from git deps). The old in-process run-marker quarantine for native plugins goes away.
9. **Manager view is egui only.** No craft-ui dependency (EffectCraft and the launcher pin different craft-ui revs).
   The view takes a small theme struct and a words function. Store crates compile for wasm32 or are target-gated,
   because the launcher's `ui-egui` builds for the web too.
10. **Consent.** The manager draws the consent sheet; `Effect::AskConsent` is not needed because the model owns the
    sheet state. Enabling a plugin for an app from the launcher counts as that app's consent (the user picked that
    app and saw the permissions).
11. **Catalogue URL and keys.** `craft_ext_market::DEFAULT_INDEX` is
    `https://raw.githubusercontent.com/arnav-hiwarkar/craft-plugins/main/dist/index.json`; pinned public keys in
    `craft_ext_core::TRUSTED_KEYS`. Tests use a generated key and a `file://` catalogue. Offline with no cache:
    Discover shows "Can't reach the plugin catalogue" and Installed still works.
12. **Saved ids.** EffectCraft saves effects as `"{plugin}.{effect}"` strings, which can't be split. `PluginRef`
    parsing matches the longest installed plugin id prefix; unknown strings stay as they are (kept, not lost).
13. **Suite root migration.** On first run EffectCraft moves `config_dir/Plugins` into the suite root
    (`craft_ext_store::location`), once.
14. **Revocations at load** come from the catalogue cache file; `ec-store` reads it in EffectCraft's load path.
15. **Upstream `crates/helper-host`** stays if its `video` module is still used by `crates/host`; only its plugin
    parts go.
16. **Test time.** The full `craft-plugin-host` suite takes about 18 minutes on archbox. Run it once at most, at the
    end of your unit. While working, run filtered tests: `nextest run -p craft-plugin-host --features testing -E 'test(<name>)'`.
17. **Development mode (owner, 21:15, overrides every VERIFY and rule 7).** Run only `$B/bin/cargo check -p <crate>
    --all-targets` (and `fmt`). Do not run nextest, cargo test, builds, wasm builds or benches. Write the tests, don't
    run them. Done means: it compiles, it is committed and landed, and you reported. Tests, builds and CI run once
    at the end of the whole programme.
18. **Never wait with `while pgrep -f "<pattern>"`.** The loop's own command line contains the pattern, so it waits
    forever. Run long commands in the foreground with a timeout, or wait on the PID (`wait <pid>` / `tail --pid`).

## Phase B: improvement loops (owner, 2026-11-27 23:00; overrides rule 17 for testing)

The base is built. From here we improve it in short loops. Tests run on GitHub CI, not on archbox.

### Where things run

| What | Where |
|---|---|
| Writing code, `cargo check -p <crate>`, `fmt`, clippy on one crate | archbox worktrees (`$B/bin/cargo`) |
| Tests, benches, multi-crate clippy, wasm checks | GitHub CI: `$B/bin/ci <ec|cx|launcher> <ref>` pushes a `ci/<branch>-<sha>` ref to GitHub; read results with `gh run list/view -R arnav-hiwarkar/<repo> -b <ci branch>` and `gh run view <id> --log-failed` |
| A single test that needs a real Mac (macOS sandbox, Metal, windowed checks) | the owner's Mac, at most 2 at a time, run by the coordinator |
| Nothing | archbox test runs (no nextest/test on archbox from now on) |

CI workflows: craft-extensions `.github/workflows/kit.yml` (lint + wasm + tests on Linux and macOS);
EffectCraft `.github/workflows/pluginkit.yml` (checks, tests, ui, plugins, kit jobs). Commits keep `[skip ci]`;
`bin/ci` is how a run starts.

### The loop

1. **Pick** the top 2-3 items from `docs/kit/IMPROVE.md` (ranked backlog; the coordinator owns it).
2. **Build**: one agent per item, its own worktree and branch, check-only locally, then `bin/ci` on its branch.
3. **Fix** from `gh run view --log-failed` until green. Two failed fixes for the same failure: stop and report.
4. **Review**: one GPT-6.2 Sol review per item (medium; high for sandbox, store, render, cache).
5. **Land** with `bin/land` only when its CI run is green and the review has no open high finding.
6. **Measure**: CI bench job numbers (counts, bytes, pixels; timing only from the owner's Mac) go into IMPROVE.md
   next to the item, before and after.

### What to improve first (ranked)

Speed and efficiency of the plugin path, then the author experience, then UI polish:
1. Measurement first: dispatch and transfer counters plus the 15-case bench suite (speed.md S3/S4) as a CI job that
   fails on more transfers, bytes or pixel changes.
2. The light-effect regression (1.1 ms -> 1.8-2.6 ms sandboxed), instance pre-instantiation and copy-on-write module
   loading (S26, S29, S30).
3. GPU path: plan memo, a uniform ring with slots of at least 512 B, warm-up plus WGSL cache, pooled draw targets
   (S14-S17).
4. EffectCraft render path: CPU-run batching, cache-key scope, static-base composite, GPU ROI (S5-S11).
5. Shrink the EffectCraft adapter towards 1,000 lines by moving shared code into the kit (`craft-ext-gpu` executor).
6. SDK: fewer lines per plugin (compare our 13 reference plugins with upstream EC wasm effects, PhotoCraft and
   VectorCraft plugin crates, and the old platform's SDK); better errors from `craft-ext check`.
7. UI: keyboard and accessibility on every plugin widget; the manager's look against the launcher's other pages.
Sources for every item: /home/ash/projects/plugin-beta/study-1127/out/{speed,core,ui,market}.md and the earlier
Mac study reports in /home/ash/projects/plugin-beta/study-1127/context/study-1127-mac/.

### Testing policy (owner, 23:05)

1. **Affected tests first.** A `ci/` run tests what the change touches. `bin/ci <repo> <ref> '<nextest filterset>'`
   puts the filter in the run; the workflow uses it (`-E <filter>`, with `-p` lists chosen by the agent). EffectCraft
   also has `cargo xtask ci --affected`. The full suite runs once per landing on `kit`, not on every try.
2. **Whose failure is it?** Before fixing a failing test outside our plugin code, check upstream's own CI read-only:
   `gh run list -R storytold/effectcraft -b main -L 5` and `gh run view <id> --log-failed -R storytold/effectcraft`.
   If it fails on upstream main too, it is upstream's: add it to `docs/kit/KNOWN-FAILURES.md` (test, upstream run
   link, date) and move on. Never skip, weaken or `#[ignore]` it. If it passes upstream and fails with us, it is ours.
3. **Flaky or real?** Re-run a failing test once by itself. If it passes alone, it shares state with another test:
   fix the shared state (each test owns its probe, folder and globals). No retries, no sleeps.
4. **Behaviour changed on purpose?** Update the test only with a reason that cites the BUILD.md decision or notes
   file, in the commit message.
5. **Two fixes failed** for the same failure: stop, write what you tried in your notes, report.
6. **Learnings.** Anything that cost more than ten minutes (a stuck tool, a stale build, an upstream surprise) gets
   one line in `docs/kit/LESSONS.md`: what happened, the rule or script that prevents it. The coordinator turns a
   lesson seen twice into a rule here or a script in `$B/bin`.

### Machines and agents (owner, 23:15)

| Machine | Runs | Limit |
|---|---|---|
| archbox (8 cores, 7 GB) | EffectCraft units (warm target), Sol and Claude agents via delegate_task | 2 cargo slots at -j 3; no tests |
| owner's Mac | kit, store, manager, launcher units as local Claude agents in `pluginkit/wt/*` clones; macOS-only tests | `nice -j 3`; at most 2 cargo runs and 2 local agents at once |
| GitHub CI | every test, bench, multi-crate clippy, wasm check | one `ci/` run per unit attempt |

Spread agents across both machines and across Claude and Sol, so one quota running out never stops the programme.
Lessons go in `docs/kit/LESSONS.md` (archbox copy: `$B/LESSONS.md`).

### Decision: immutable bundles by digest (2026-11-28 03:45; replaces mutable slots, staging and promotion)

Three reviews in a row found races in swapping files inside `<suite>/plugins/<id>/` while other processes run it.
The premise was wrong. New layout, nothing in it is ever changed after publish:

- `<suite>/plugins/<id>/<digest>/` holds one installed release, with its origin record inside. It is published by
  unpacking into `<suite>/plugins/.tmp/<random>/`, hashing, then one rename to its digest name. If that name exists,
  the temporary copy is discarded (installing the same bytes twice is a no-op).
- `<suite>/apps/<app>/state.json` maps each plugin id to the digest that app approved, its grants, sandbox choice
  and enabled flag. Every write is under that app's state lock; an approval names a digest and is checked against
  that digest's own manifest.
- An update installs a new digest. Apps whose grants cover the new manifest move to it (rebind under the state lock,
  checked against the new digest's manifest); the rest keep their digest and see "update waiting". The newest
  installed version that an app hasn't approved is its pending update. Rollback points consent back at an older digest.
- A running app holds a lease (a locked file under `<digest>/.leases/`) on every digest it has loaded. Garbage
  collection, under the install lock, deletes a digest folder only when no app's state names it, no lease is held,
  and it is not the newest installed version of its id. Uninstall clears every app's consent for the id, then
  collects.
- Native helpers and wasm reads use the digest folder directly: it can't change, so no snapshots are needed.
- Revocations are checked against the digest and its origin, read from the same folder.
- Opening a registry finishes nothing and recovers nothing except deleting `.tmp/` leftovers: there are no swaps.
- The old `<suite>/plugins/<id>/` layout converts on open, once, under the install lock.

### Decision: one atomic store metadata file (2026-11-28 06:50; refines "immutable bundles by digest")

The intent-file approach kept producing replay races. All store metadata now lives in one `<suite>/store.json`
(current digest and versions with origins per plugin, consents per app, quarantine records by app, id and digest),
changed only by lock, read, modify, atomic write. Content stays as immutable digest folders published before the
metadata that names them; GC removes orphans. No intents, no replay, no per-app state files.

19. **Run only the CI jobs you need while iterating (09:40).** `$B/bin/ci <repo> <ref> '<packages>' '<filter>' '<jobs>'`;
    jobs are space-separated names. EffectCraft: checks, package, tests, ui, plugins, kit (plus gpu-bench once added);
    craft-extensions: lint, test, bench, author. Example: `$B/bin/ci ec forgejo/kit-x '' '' 'checks tests'`. Run the
    full set (no jobs argument) once before you report or land. Merge forgejo/kit first so your branch has the job
    switches. GitHub runs about 20 jobs at once for the whole account; a full EffectCraft run is 8 of them.
20. **Never run a full EffectCraft CI run (owner, 09:50; overrides rule 19's "full set once").** Run only the jobs and
    tests your change touches (`bin/ci` with packages, filter and jobs). Land when those are green and the review is
    clean. Spend the time on development, not CI.
