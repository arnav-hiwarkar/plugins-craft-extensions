# Plugin quickstart

From nothing to your own effect in a Craft app in about five minutes. The app in the examples is EffectCraft.
Fixtures, panels and packaging are covered further in [Build and check a plugin](../kit/authoring.md).

You need Rust 1.95 or newer (`rustc --version` prints it) with its WebAssembly target, the app, and
`craft-ext`, the kit's command line tool. Add the target once, then install `craft-ext` at the kit commit the
app pins (the `rev` of `craft-plugin` in the app's `Cargo.toml`):

```sh
rustup target add wasm32-unknown-unknown
cargo install --git https://github.com/arnav-hiwarkar/plugins-craft-extensions --rev <rev> craft-ext-cli craft-plugin-helper
```

`craft-plugin-helper` is only needed to run a native build.

You use two terminals: **terminal 1** runs the app, **terminal 2** runs every other command on this page, from
the folder that will hold your plugin. Until step 6 you need only terminal 2.

## 1. Make the plugin

In terminal 2:

```sh
craft-ext new my-tint
```

```
Created my-tint. Run craft-ext build my-tint, then craft-ext check my-tint.
```

The folder holds `Cargo.toml`, `plugin.json` (the id, name, licence and the permissions it asks for),
`src/lib.rs` and one fixture, `fixtures/tint-white`. `Cargo.toml` takes the SDK, `craft-plugin`, by git at
the commit `craft-ext` was built from, so the plugin builds against the app's SDK. The parameters are
declared once with `params!`, the effect reads them into a struct, and `export!` makes the plugin loadable.

`--template` picks another start: `gpu-effect` (a GPU kernel with the same pass on the CPU), `panel` (a panel
that follows the selection and adds nulls), `tool` (a viewer tool that drops a null where you click), `task` (a
background task with progress and cancel) or `data` (a preset and a LUT with no code). The code templates
come with their own tests; the default, `effect`, comes with one fixture. This is the whole `src/lib.rs` the
default wrote:

`my-tint/src/lib.rs`:

```rust
use craft_plugin::prelude::*;

params! {
    struct Settings {
        amount: f64 = percent("Amount", 100.0),
        tint: [f32; 4] = color("Tint", [1.0, 0.55, 0.25, 1.0]),
    }
}

struct Tint;

impl Effect for Tint {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("my-tint", "My Tint", "Color Correction").params(Settings::params())
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> Result<()> {
        let settings = Settings::read(cx);
        let mix = (settings.amount / 100.0) as f32;
        let gain = settings.tint.map(|tint| 1.0 + (tint - 1.0) * mix);
        frame.map(|[r, g, b, a]| [r * gain[0], g * gain[1], b * gain[2], a]);
        Ok(())
    }
}

fn plugin() -> Plugin {
    Plugin::new().effect(Tint)
}

craft_plugin::export!(plugin);
```

## 2. Look at it without the app

```sh
craft-ext render my-tint
```

```
rendered `my-tint` at 320x180 in 0.63 ms (sandboxed): my-tint/target/my-tint.png
```

It builds the sandboxed module and renders the effect on a built-in test image. Set parameters, the image
and the size:

```sh
craft-ext render my-tint --set amount=50 --set tint=0.2,0.6,1,1 --pattern checker --size 640x360
```

```
rendered `my-tint` at 640x360 in 1.03 ms (sandboxed): my-tint/target/my-tint.png
```

`--set` reads each value as the kind its parameter declares (a number, a colour as `r,g,b` or `r,g,b,a`, …)
and a wrong value names the parameter and what it takes. The patterns are `photo`, `gradient`, `checker`,
`shapes`, `text` and `empty`; `--in picture.png` renders on your own picture, and `--native` uses a native
build.

## 3. Build and check it

```sh
craft-ext build my-tint
craft-ext check my-tint
```

```
Packed …/my-tint/com.example.my-tint-0.1.0.craftplugin
1 fixture passed
Checked com.example.my-tint and rendered 1 effect(s).
warning: plugin id `com.example.my-tint` is the placeholder `craft-ext new` writes; give it your own before publishing
```

`build` writes `plugin.wasm` into the folder and packs it; `pack --out DIR` puts the package and the unpacked
bundle somewhere else, and `pack --native` adds this machine's native library. `check` loads that build with the same checks the
app runs (the manifest, the permissions it asks for, reserved and malformed ids), renders every effect and
compares each fixture. A fixture is a folder under `fixtures/` with `params.json`, an `input.png` (or a
`size`) and the `expected.png` the render must match. `params.json` names the effect and may set `params`,
`tolerance`, `time`, `scale`, `float`, `masks` and `layers`.

## 4. Change it

Make the effect invert the picture before it tints it. In `my-tint/src/lib.rs` change the line in
`render`:

```diff
-        frame.map(|[r, g, b, a]| [r * gain[0], g * gain[1], b * gain[2], a]);
+        frame.map(|[r, g, b, a]| [(a - r) * gain[0], (a - g) * gain[1], (a - b) * gain[2], a]);
```

Build and check again. The fixture fails, and `check` writes `actual.png` and `diff.png` (red marks every
pixel that changed) beside it:

```
craft-ext: plugin `com.example.my-tint`, effect `my-tint` fixture `tint-white`, fixture compare: 1 pixels differ by more than 0/255 (largest 255/255, first at (0, 0)). See …/fixtures/tint-white/actual.png and …/fixtures/tint-white/diff.png
```

If the new picture is right, store it with `--bless`:

```sh
craft-ext check --bless my-tint
```

```
1 fixture blessed
Checked com.example.my-tint and rendered 1 effect(s).
```

A typo stops the build with the file and line:

```
error[E0609]: no field `amont` on type `Settings`
  --> src/lib.rs:23:29
   |
23 |         let mix = (settings.amont / 100.0) as f32;
   |                             ^^^^^ unknown field
   |
help: a field with a similar name exists
   |
23 |         let mix = (settings.amount / 100.0) as f32;
   |                                +
```

## 5. Test it in Rust

Fixtures cover what a render looks like. For relations a picture cannot state, add `craft-plugin-host` with
the `testing` feature to `[dev-dependencies]`, at the same `rev`, and render through `TestPlugin`, as the code
templates do.

## 6. Run it in the app

In terminal 1, start the app with its control channel on port 9877 (EffectCraft from a checkout:
`cargo run -p effectcraft -- --control 9877`).

In terminal 2, let `dev` rebuild and reload the plugin on every save:

```sh
craft-ext dev my-tint
```

```
watching …/my-tint and loading it into the app on port 9877; Ctrl-C stops
```

`dev` loads the plugin for this session only, with the permissions its `plugin.json` asks for, so there is
nothing to approve. In the app, make something to apply it to: **Composition ▸ New Composition...**
(Cmd+N) and **OK**, then **Layer ▸ New ▸ Solid...** (Cmd+Y) and **OK**. With the solid selected, apply
**My Tint** from Effects & Presets, Color Correction. Each save prints one line and the frame in the app
changes:

```
reloaded com.example.my-tint: built in <seconds> s
```

A failed build prints the compiler's message and leaves the running plugin as it was. The plugin's own
`log!` lines, panics and failed calls print too while the app runs it:

```
[error] the plugin panicked at src/lib.rs:27:17: index out of bounds: the len is 4 but the index is 4
[error] render of effect `my-tint` failed: the plugin stopped: …
```

To read the log without `dev`, ask the running app from terminal 2:

```sh
effectcraft-cli exec plugin.log '{"id": "com.example.my-tint"}' --bridge 9877
```

## 7. Share it

Give the plugin your own id in `plugin.json`, then:

```sh
craft-ext build my-tint
```

The `.craftplugin` file it writes into the folder is what a user installs: **Window ▸ Plug-ins ▸ Manage
plugins... ▸ Install from file**, choose the file, then turn the plugin on in the manager to grant the
permissions it asks for and start it. `craft-ext bench my-tint` times the sandboxed and the native
build at 1080p and 4K.

## When something goes wrong

| You see | Do |
|---|---|
| `craft-ext: --set amout=50: effect `my-tint` has no parameter `amout`; its parameters are amount, tint` | Use one of the ids listed |
| `effect `x` declares that each row reads rows at most 0 away, but rendering in bands changed pixel (12, 90)` | Return `Layout::neighbourhood(rows)` with the distance the effect reads, or `Layout::whole_frame()` |
| `permission denied: this plugin does not have `document.write`` | Add it to `permissions` in `plugin.json` |
| `the plugin panicked at src/lib.rs:27:17: …` | The file and line are where your code panicked |
| `… fixture compare: 1 pixels differ …` | Open `diff.png`; accept with `craft-ext check --bless` if the change is right |
| A warning mark on the effect in Effect Controls | The render returned an error; `craft-ext dev` prints it, and so does the `plugin.log` command in step 6 |
