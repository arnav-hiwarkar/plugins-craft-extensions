# Plugin capabilities (kit api 2)

New in api 2. Everything here is optional: a v1 `plugin.json` and a plugin built with an older SDK keep working.

## plugin.json, version 2

```json
{
  "id": "io.github.alice.glow",
  "name": "Glow",
  "version": "1.2.0",
  "api": 2,
  "entry": { "wasm": "plugin.wasm" },
  "permissions": ["files.read"],
  "apps": { "effectcraft": ">=0.9, <2" },
  "reasons": { "files.read": "Loads the LUT files you pick" },
  "license": "MIT OR Apache-2.0",
  "source": "https://github.com/alice/glow",
  "help": "docs/help.md",
  "changes": "CHANGES.md",
  "strings": { "en": "strings/en.json", "de": "strings/de.json" },
  "settings": "glow-settings"
}
```

| Field | Meaning |
|---|---|
| `api` | Kit api the plugin was written for. Missing means 1. An app refuses a plugin whose `api` is newer than its own (`craft_plugin::API`). |
| `apps` | App id to semver range. Empty means every app. An app not listed does not load the plugin (`Manifest::supports(app, version)`). |
| `reasons` | Why each permission is asked. Shown next to the permission when the user is asked to allow it. Every key must be in `permissions`. |
| `license` | SPDX expression. |
| `source` | Public source repository URL. |
| `help`, `changes` | Markdown files in the bundle, shown in the plugin manager. |
| `strings` | Locale to a JSON `{ "key": "text" }` file in the bundle. See Localisation. |
| `settings` | Id of one of the plugin's panels. The manager offers "Open settings" for it. |

With `"api": 2`, `version` must be a semantic version (`1.2.0`). Paths are relative, inside the bundle, with no `..`.

## Hooks: before save and before export

```rust
use craft_plugin::prelude::*;
use craft_plugin::{HookKind, HookReply};

Plugin::new().hook(HookKind::BeforeExport, |path| {
    Ok(if path.ends_with(".gif") {
        HookReply::Veto { reason: "GIF drops the alpha this look needs; export to .mov".into() }
    } else {
        HookReply::Continue
    })
})
```

A veto stops an export. A save always goes ahead; the reason is shown as a notice. The app only calls hooks the plugin
declared. On the wire: `{"call":"hook","kind":"before_export","path":"/out/a.gif"}`, reply
`{"reply":"continue"}` or `{"reply":"veto","reason":"..."}`. Apps call `Plugin::hook(host, kind, path)`.

## Identity: skip the plugin when it would change nothing

```rust
EffectSpec::new("glow", "Glow", "Light")
    .param(Param::slider("amount", "Amount", 1.0, 0.0..=1.0))
    .identity_when([("amount", Value::Number(0.0))])
```

When every param named in one rule has its value, the app passes the layer through and does not call the plugin. A
param the app did not send counts as its default. A rule must name at least one of the effect's own params.

## Saved plugin identity

Apps save a `PluginRef { plugin, item, version }` for each plugin effect, panel, tool or data blob, as
`plugin/item@version`:

```rust
let saved = PluginRef::new("io.github.alice.glow", "bloom", "1.2.0").to_saved(); // "io.github.alice.glow/bloom@1.2.0"
let read = PluginRef::parse_saved("io.github.alice.glow.bloom", installed_ids);  // older "{plugin}.{effect}" form
```

An older `"{plugin}.{effect}"` string is split at the longest installed plugin id. A string that cannot be read stays
`Saved::Raw` and is written back unchanged. When the plugin is missing, `ItemKind::missing_policy()` says what happens:
an effect passes its input through, a panel or tool is hidden, plugin data is kept as it is.

## Localisation

Write a label as `"@key"`. Effect names, categories, param names, popup options, preset names, panel titles, command
titles and menus, task titles and tool names can all be keys.

```rust
EffectSpec::new("glow", "@glow.name", "@category.light").param(Param::slider("amount", "@glow.amount", 1.0, 0.0..=1.0))
```

`strings/de.json`:

```json
{ "glow.name": "Leuchten", "glow.amount": "Stärke" }
```

When the plugin loads, the app looks the key up in the table for its locale (`de-AT`), then its language (`de`), then
`en`. A key found nowhere shows as the key without `@`. Apps set the locale once with
`craft_plugin_host::set_locale("de")` before loading plugins.

### Text in panels, forms and overlays

The same keys work in everything a plugin sends while it runs: panel and effect-control widgets (labels, buttons,
sliders, hints, options, tabs, group titles, list columns and cells, menus, tooltips, progress text), the panel menu,
canvas and overlay text, handle names, form titles, field names and options, notifications, task progress and a hook's
veto reason. The app translates them with the plugin's tables when the reply arrives, so the plugin writes no
lookup code. Text the user typed (`text_edit`, `text_area` values) is never translated.

Add arguments with `tr`, which fills `{0}`, `{1}` in the table text in order:

```rust
ui.label(&craft_plugin::tr("export.saved", &[&path, &frames]));
```

```json
{ "export.saved": "Saved {1} frames to {0}" }
```

At run time a string is replaced only when the whole string is a key that a table has. A key found nowhere shows as
written, with its `@`, so user data such as a layer called `@ash` is never changed. Widget ids come from the
untranslated key, so a widget keeps its state and clicks in every language. `craft_plugin::host::locale()` returns
the app's locale (`en` by default) for text the plugin formats itself, such as numbers and dates. Changing the
locale takes a plugin reload.

## Parameter supervision and display text

Declare either capability on an effect parameter with `Param::supervises()` or `Param::format()`. In `params!`, put
`#[supervises]` or `#[format]` before the field. Both flags default to false and are refused on buttons and layers,
which hold no value.

The host sends `Call::ParamChanged { effect, instance, param, values }` to `Effect::param_changed(instance, param,
values)` for a supervising `param`. `values` holds the edited value and the current values of the effect's other
parameters; `instance` tells effect instances apart. Return `Vec<ParamChange>` with any of `Set`, `Show`, `Hide`,
`Enable`, `Disable` and `Range`. `craft_plugin_host::Plugin::param_changed` checks the reply before the app sees it
and refuses the whole reply when any change is wrong:

- every change names a parameter of the same effect, and `Set` never names the supervising parameter;
- `Set` values are fitted to the parameter like any other value, so a slider clamps (13 on a 0..10 slider is 10) and
  NaN or infinity is refused for every numeric kind;
- `Range` applies to sliders only. It must be finite, ordered and inside the declared range. The host keeps it as
  that instance's active bounds until a later `Range` for the same parameter replaces it; to restore the declared
  bounds, send them as a `Range`. A `Set` in the same or a later reply, and a parsed value for that instance, are
  clamped to the active bounds.

`Call::FormatValue { effect, param, value }` returns display text from `Effect::format_value`, such as `"3 px"`.
Make it depend only on the effect, parameter and value: `Plugin::format_value` caches successful text by those
inputs. It returns `None` when the parameter does not declare `format`, or when the plugin fails or times out; a
failure is not cached, so the next call asks again.

`Call::ParseValue { effect, param, text }` returns a `Value` from `Effect::parse_value`; return an error for text
you cannot read. `Plugin::parse_value(effect, instance, param, text)` returns `Ok(None)` when the parameter does
not declare `format`, and otherwise the parsed value fitted to the parameter and to the instance's active bounds.

All three use the interactive call deadline. The kit only answers these calls; when to ask (which edits supervise,
how the changes join the app's undo history, where formatted text shows) is up to the app.
