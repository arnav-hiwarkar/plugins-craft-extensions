use crate::curve::{CURVE_CHANNELS, Curve, check_points};
use crate::effect::{Cx, Image};
use crate::gradient::Gradient;
use std::collections::BTreeMap;

use crate::wire::{EffectSpec, Param, ParamKind, Value};

pub trait FromParam: Sized {
    fn from_param(cx: &Cx, id: &'static str) -> Self;
}

impl FromParam for f64 {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.f(id)
    }
}

impl FromParam for f32 {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.f(id) as f32
    }
}

impl FromParam for bool {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.bool(id)
    }
}

impl FromParam for usize {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.index(id)
    }
}

impl FromParam for i64 {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.f(id).round() as i64
    }
}

impl FromParam for u32 {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        u32::try_from(cx.index(id)).unwrap_or(u32::MAX)
    }
}

impl FromParam for [f64; 2] {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.point(id)
    }
}

impl FromParam for [f64; 3] {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.point3(id)
    }
}

impl FromParam for [f32; 4] {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.color(id)
    }
}

impl FromParam for Gradient {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.gradient(id).clone()
    }
}

impl FromParam for String {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.text(id).to_string()
    }
}

impl FromParam for Curve {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.curve(id)
    }
}

impl FromParam for Vec<Curve> {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        cx.curves(id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerParam {
    pub id: &'static str,
    pub connected: bool,
}

impl LayerParam {
    pub fn image(&self, cx: &Cx) -> Option<Image> {
        self.connected.then(|| cx.layer(self.id)).flatten()
    }

    pub fn image_at(&self, cx: &Cx, comp_time: f64) -> Option<Image> {
        self.connected.then(|| cx.layer_at(self.id, comp_time)).flatten()
    }
}

impl FromParam for LayerParam {
    fn from_param(cx: &Cx, id: &'static str) -> Self {
        LayerParam { id, connected: cx.bool(id) }
    }
}

impl Param {
    pub fn default_value(&self, layer_size: [f64; 2]) -> Value {
        let [w, h] = layer_size;
        match &self.kind {
            ParamKind::Slider { default, .. } | ParamKind::Percent { default, .. } | ParamKind::Angle { default } => Value::Number(*default),
            ParamKind::Checkbox { default } => Value::Bool(*default),
            ParamKind::Point { default } => Value::List(vec![default[0] * w, default[1] * h]),
            ParamKind::Point3 { default } => Value::List(vec![default[0] * w, default[1] * h, default[2]]),
            ParamKind::Color { default } => Value::List(default.to_vec()),
            ParamKind::Text { default } | ParamKind::Custom { default } => Value::Text(default.clone()),
            ParamKind::Layer => Value::Bool(false),
            ParamKind::Mask => Value::Number(0.0),
            ParamKind::Gradient { default } => Value::Gradient(default.clone()),
            ParamKind::Curve { default, channels } => Value::Text(crate::curve::default_curves_text(default, *channels)),
            ParamKind::Button => Value::Bool(false),
            ParamKind::Choice { default, .. } => Value::Text(default.clone()),
            ParamKind::Int { default, .. } => Value::Number(*default as f64),
            ParamKind::File { .. } => Value::File(crate::wire::FileRef::default()),
        }
    }

    /// Reads a value from a saved project: a choice saved as an index (before API 3) loads as that option's id in the
    /// current order, and a value that no longer fits loads as the default, with a warning saying so.
    pub fn load(&self, saved: Value, layer_size: [f64; 2]) -> (Value, Option<String>) {
        if let (ParamKind::Choice { options, .. }, Value::Number(at)) = (&self.kind, &saved)
            && at.fract() == 0.0
            && *at >= 0.0
            && let Some(option) = options.get(*at as usize)
        {
            return (Value::Text(option.id.clone()), None);
        }
        match self.fit(saved) {
            Ok(value) => (value, None),
            Err(error) => (self.default_value(layer_size), Some(format!("{error}; it loads as its default"))),
        }
    }

    pub fn fit(&self, value: Value) -> Result<Value, String> {
        let list = |items: &[f64], n: usize| (items.len() == n).then(|| Value::List(items.to_vec()));
        let fitted = match (&self.kind, &value) {
            (ParamKind::Slider { min, max, .. }, Value::Number(n)) => Some(Value::Number(n.max(*min).min(*max))),
            (ParamKind::Percent { .. } | ParamKind::Angle { .. }, Value::Number(n)) => Some(Value::Number(*n)),
            (ParamKind::Mask, Value::Number(n)) => Some(Value::Number(n.max(0.0).trunc())),
            (ParamKind::Int { min, max, .. }, Value::Number(n)) if !n.is_nan() => Some(Value::Number(n.round().clamp(*min as f64, *max as f64))),
            (ParamKind::Choice { options, .. }, Value::Text(id)) if options.iter().any(|option| &option.id == id) => Some(value.clone()),
            (ParamKind::Checkbox { .. } | ParamKind::Layer, Value::Bool(b)) => Some(Value::Bool(*b)),
            (ParamKind::File { .. }, Value::File(_)) => Some(value.clone()),
            (ParamKind::Point { .. }, Value::List(items)) => list(items, 2),
            (ParamKind::Point3 { .. }, Value::List(items)) => list(items, 3),
            (ParamKind::Color { .. }, Value::List(items)) => list(items, 4),
            (ParamKind::Text { .. } | ParamKind::Custom { .. }, Value::Text(text)) => Some(Value::Text(text.clone())),
            (ParamKind::Gradient { .. }, Value::Gradient(gradient)) => Some(Value::Gradient(gradient.clone().limited())),
            (ParamKind::Curve { channels, .. }, Value::Text(text)) => {
                let curves = crate::curve::parse_curves(text, if *channels { CURVE_CHANNELS } else { 1 })
                    .map_err(|error| format!("parameter `{}`: {error}", self.id))?;
                Some(Value::Text(crate::curve::curves_text(&curves)))
            }
            _ => None,
        };
        fitted.ok_or_else(|| {
            let wanted = match &self.kind {
                ParamKind::Choice { options, .. } => {
                    let ids: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
                    return format!("parameter `{}` takes one of the option ids {ids:?}, not {}", self.id, given(&value));
                }
                ParamKind::Int { .. } => "a whole number",
                ParamKind::Slider { .. } | ParamKind::Percent { .. } | ParamKind::Angle { .. } => "a number",
                ParamKind::Mask => "an index",
                ParamKind::Checkbox { .. } | ParamKind::Layer => "true or false",
                ParamKind::Point { .. } => "a list of 2 numbers",
                ParamKind::Point3 { .. } => "a list of 3 numbers",
                ParamKind::Color { .. } => "a list of 4 numbers",
                ParamKind::Text { .. } | ParamKind::Custom { .. } => "text",
                ParamKind::Gradient { .. } => "a gradient",
                ParamKind::Curve { .. } => "curve points as text, such as \"0,0 0.5,0.7 1,1\"",
                ParamKind::Button => "no value, as it is a button",
                ParamKind::File { .. } => "a file as its path, digest and size",
            };
            format!("parameter `{}` takes {wanted}, not {}", self.id, given(&value))
        })
    }
}

fn given(value: &Value) -> String {
    match value {
        Value::Number(n) => format!("the number {n}"),
        Value::Bool(b) => format!("{b}"),
        Value::Text(text) => format!("the text {text:?}"),
        Value::List(items) => format!("a list of {} numbers", items.len()),
        Value::Gradient(_) => "a gradient".into(),
        Value::File(file) => format!("the file {}", file.path),
    }
}

fn check_kind(param: &Param) -> Result<(), String> {
    match &param.kind {
        ParamKind::Choice { options, default } => {
            if let Some(twice) = options.iter().enumerate().find(|(at, option)| options[..*at].iter().any(|before| before.id == option.id)) {
                return Err(format!("parameter `{}` lists the option id `{}` twice; give each option its own id", param.id, twice.1.id));
            }
            if !options.iter().any(|option| &option.id == default) {
                let ids: Vec<&str> = options.iter().map(|option| option.id.as_str()).collect();
                return Err(format!("parameter `{}` has the default `{default}`, which is not one of its option ids {ids:?}", param.id));
            }
            Ok(())
        }
        ParamKind::Int { min, max, .. } if min > max => {
            Err(format!("parameter `{}` has the range {min}..={max}; give the smaller end first", param.id))
        }
        ParamKind::Int { default, min, max } if !(min..=max).contains(&default) => {
            Err(format!("parameter `{}` has the default {default}, outside its range {min}..={max}", param.id))
        }
        _ => Ok(()),
    }
}

impl EffectSpec {
    /// Every param's default value, with points placed on a layer of `layer_size`; buttons have none.
    pub fn defaults(&self, layer_size: [f64; 2]) -> BTreeMap<String, Value> {
        self.params.iter().filter(|param| param.kind != ParamKind::Button).map(|param| (param.id.clone(), param.default_value(layer_size))).collect()
    }
}

const MAX_PARAMS: usize = 512;
const MAX_ID_BYTES: usize = 256;
const MAX_ID_DEPTH: usize = 8;

fn check_id(id: &str, bounded: bool) -> Result<(), String> {
    if bounded && id.len() > MAX_ID_BYTES {
        return Err(format!("is {} bytes long; at most {MAX_ID_BYTES} are allowed", id.len()));
    }
    if id.split('/').count() > MAX_ID_DEPTH {
        return Err(format!("nests {} levels deep; at most {MAX_ID_DEPTH} are allowed", id.split('/').count()));
    }
    for part in id.split('/') {
        if part.is_empty() {
            return Err("has an empty part; each part between `/` needs a name".into());
        }
        if part.starts_with(['#', '@']) {
            return Err(format!(
                "has a part starting with `{}`, which property paths read as an index or a uid; start it with another character",
                &part[..1]
            ));
        }
        if bounded && part.contains(char::is_control) {
            return Err("contains a control character; use printable characters".into());
        }
    }
    Ok(())
}

fn shown(id: &str) -> String {
    match id.char_indices().nth(40) {
        Some((end, _)) => format!("{}…", &id[..end]),
        None => id.to_string(),
    }
}

impl EffectSpec {
    pub fn check(&self) -> Result<(), String> {
        self.check_bounded(true)
    }

    pub fn check_bounded(&self, bounded: bool) -> Result<(), String> {
        if bounded && self.params.len() > MAX_PARAMS {
            return Err(format!("effect `{}` declares {} parameters; at most {MAX_PARAMS} are allowed", self.id, self.params.len()));
        }
        let mut seen = std::collections::BTreeSet::new();
        for param in &self.params {
            check_id(&param.id, bounded).map_err(|problem| format!("effect `{}`: parameter id `{}` {problem}", self.id, shown(&param.id)))?;
            if !seen.insert(param.id.as_str()) {
                return Err(format!("effect `{}` declares the parameter id `{}` twice; give each parameter its own id", self.id, param.id));
            }
        }
        for param in &self.params {
            if let ParamKind::Slider { min, max, .. } = param.kind
                && min.partial_cmp(&max).is_none_or(std::cmp::Ordering::is_gt)
            {
                return Err(format!("effect `{}`: parameter `{}` has the range {min}..={max}; give the smaller end first", self.id, param.id));
            }
            if let ParamKind::Slider { default, min, max, .. } = param.kind
                && !(min..=max).contains(&default)
            {
                return Err(format!("effect `{}`: parameter `{}` defaults to {default}, outside its range {min}..={max}", self.id, param.id));
            }
            check_kind(param).map_err(|error| format!("effect `{}`: {error}", self.id))?;
            if let ParamKind::Gradient { default } = &param.kind {
                default.check().map_err(|error| format!("effect `{}`: gradient `{}` {error}", self.id, param.id))?;
            }
            if let ParamKind::Curve { default, .. } = &param.kind {
                check_points(default).map_err(|error| format!("effect `{}`: parameter `{}`: the default {error}", self.id, param.id))?;
            }
            param.check_conditions("parameter", &self.params).map_err(|error| format!("effect `{}`: {error}", self.id))?;
        }
        for preset in &self.presets {
            for (id, value) in &preset.values {
                let Some(param) = self.params.iter().find(|param| param.id == *id) else {
                    let known: Vec<&str> = self.params.iter().map(|param| param.id.as_str()).collect();
                    return Err(format!("effect `{}`: preset `{}` sets `{id}`, which is not one of its parameters {known:?}", self.id, preset.name));
                };
                param.fit(value.clone()).map_err(|error| format!("effect `{}`: preset `{}`: {error}", self.id, preset.name))?;
            }
        }
        Ok(())
    }
}

pub mod fits {
    #[diagnostic::on_unimplemented(
        message = "a slider, percent or angle parameter is read as a number, so its field cannot be `{Self}`",
        label = "declare this field as `f64` or `f32`"
    )]
    pub trait Number {}
    impl Number for f64 {}
    impl Number for f32 {}

    #[diagnostic::on_unimplemented(
        message = "a checkbox parameter is read as `bool`, so its field cannot be `{Self}`",
        label = "declare this field as `bool`"
    )]
    pub trait Flag {}
    impl Flag for bool {}

    #[diagnostic::on_unimplemented(
        message = "a mask parameter is read as an index, so its field cannot be `{Self}`",
        label = "declare this field as `usize` or `u32`"
    )]
    pub trait Index {}
    impl Index for usize {}
    impl Index for u32 {}

    #[diagnostic::on_unimplemented(
        message = "an int parameter is read as `i64`, so its field cannot be `{Self}`",
        label = "declare this field as `i64`"
    )]
    pub trait Int {}
    impl Int for i64 {}

    #[diagnostic::on_unimplemented(
        message = "a choice parameter is read as an enum declared with `options!`, so its field cannot be `{Self}`",
        label = "declare this field as the `options!` enum its default comes from"
    )]
    pub trait Pick {}
    impl<T: crate::Options> Pick for T {}

    #[diagnostic::on_unimplemented(
        message = "a point parameter is read as `[f64; 2]`, so its field cannot be `{Self}`",
        label = "declare this field as `[f64; 2]`"
    )]
    pub trait Point {}
    impl Point for [f64; 2] {}

    #[diagnostic::on_unimplemented(
        message = "a point3 parameter is read as `[f64; 3]`, so its field cannot be `{Self}`",
        label = "declare this field as `[f64; 3]`"
    )]
    pub trait Point3 {}
    impl Point3 for [f64; 3] {}

    #[diagnostic::on_unimplemented(
        message = "a color parameter is read as `[f32; 4]`, so its field cannot be `{Self}`",
        label = "declare this field as `[f32; 4]`"
    )]
    pub trait Colour {}
    impl Colour for [f32; 4] {}

    #[diagnostic::on_unimplemented(
        message = "a text or custom parameter is read as `String`, so its field cannot be `{Self}`",
        label = "declare this field as `String`"
    )]
    pub trait Text {}
    impl Text for String {}

    #[diagnostic::on_unimplemented(
        message = "a layer parameter is read as `LayerParam`, so its field cannot be `{Self}`",
        label = "declare this field as `LayerParam`"
    )]
    pub trait Layer {}
    impl Layer for super::LayerParam {}

    #[diagnostic::on_unimplemented(
        message = "a gradient parameter is read as `Gradient`, so its field cannot be `{Self}`",
        label = "declare this field as `Gradient`"
    )]
    pub trait Gradient {}
    impl Gradient for crate::gradient::Gradient {}

    pub fn slider<T: Number>() {}
    pub fn percent<T: Number>() {}
    pub fn angle<T: Number>() {}
    pub fn checkbox<T: Flag>() {}
    pub fn choice<T: Pick>() {}
    pub fn int<T: Int>() {}
    pub fn mask<T: Index>() {}
    pub fn point<T: Point>() {}
    pub fn point3<T: Point3>() {}
    pub fn color<T: Colour>() {}
    pub fn text<T: Text>() {}
    pub fn custom<T: Text>() {}
    pub fn layer<T: Layer>() {}
    pub fn gradient<T: Gradient>() {}

    #[diagnostic::on_unimplemented(
        message = "a curve parameter is read as `Curve`, or `Vec<Curve>` with `.channels()`, so its field cannot be `{Self}`",
        label = "declare this field as `Curve` or `Vec<Curve>`"
    )]
    pub trait Curves {}
    impl Curves for crate::Curve {}
    impl Curves for Vec<crate::Curve> {}

    pub fn curve<T: Curves>() {}
}

/// Declares an effect's parameters and a struct that reads them.
///
/// ```compile_fail,E0277
/// craft_plugin::params! { struct Wrong { name: String = slider("Name", 1.0, 0.0..=2.0) } }
/// ```
///
/// A `choice` takes its options and default from an [`options!`](crate::options!) enum, and its field has that type.
///
/// ```compile_fail,E0277
/// craft_plugin::options! { enum Mode { Fast = ("fast", "Fast"), Best = ("best", "Best") } }
/// craft_plugin::params! { struct Wrong { mode: f64 = choice("Mode", Mode::Best) } }
/// ```
#[macro_export]
macro_rules! params {
    ($(#[$meta:meta])* $vis:vis struct $name:ident { $($body:tt)* }) => {
        $crate::params!(@munch [$(#[$meta])* $vis struct $name] [] $($body)*);
    };
    (@id $field:ident) => { ::core::stringify!($field) };
    (@make choice $id:expr, $name:expr, $default:expr) => { $crate::Param::choice_of($id, $name, $default) };
    (@make $kind:ident $id:expr, $($arg:tt)*) => { $crate::Param::$kind($id, $($arg)*) };
    (@id $field:ident $id:literal) => { $id };
    (@munch $head:tt [$($done:tt)*] $group:literal { $($inner:tt)* } , $($rest:tt)*) => {
        $crate::params!(@group $head [$($done)*] $group [$($rest)*] $($inner)*);
    };
    (@munch $head:tt [$($done:tt)*] $group:literal { $($inner:tt)* } $($rest:tt)*) => {
        $crate::params!(@group $head [$($done)*] $group [$($rest)*] $($inner)*);
    };
    (@munch $head:tt [$($done:tt)*] $fvis:vis $field:ident $(as $id:literal)? : $ty:ty = $kind:ident ( $($arg:tt)* ) $(. $method:ident ( $($method_arg:tt)* ))* $(, $($rest:tt)*)?) => {
        $crate::params!(@munch $head [$($done)* ($fvis, $field, $ty, $crate::params!(@id $field $($id)?), $kind, ($($arg)*), ($(. $method ( $($method_arg)* ))*))] $($($rest)*)?);
    };
    (@group $head:tt [$($done:tt)*] $group:literal [$($rest:tt)*] $fvis:vis $field:ident $(as $id:literal)? : $ty:ty = $kind:ident ( $($arg:tt)* ) $(. $method:ident ( $($method_arg:tt)* ))* $(, $($inner:tt)*)?) => {
        $crate::params!(@group $head [$($done)* ($fvis, $field, $ty, ::core::concat!($group, "/", $crate::params!(@id $field $($id)?)), $kind, ($($arg)*), ($(. $method ( $($method_arg)* ))*))] $group [$($rest)*] $($($inner)*)?);
    };
    (@group $head:tt [$($done:tt)*] $group:literal [$($rest:tt)*]) => {
        $crate::params!(@munch $head [$($done)*] $($rest)*);
    };
    (@munch [$(#[$meta:meta])* $vis:vis struct $name:ident] [$(($fvis:vis, $field:ident, $ty:ty, $id:expr, $kind:ident, ($($arg:tt)*), ($(. $method:ident ( $($method_arg:tt)* ))*)))*]) => {
        $(#[$meta])*
        $vis struct $name {
            $($fvis $field: $ty,)*
        }

        impl $name {
            pub const IDS: &'static [&'static str] = &[$($id),*];

            pub fn params() -> ::std::vec::Vec<$crate::Param> {
                ::std::vec![$($crate::params!(@make $kind $id, $($arg)*) $(. $method ( $($method_arg)* ))*),*]
            }

            pub fn read(cx: &$crate::Cx) -> Self {
                $($crate::typed::fits::$kind::<$ty>();)*
                let _ = cx;
                $name { $($field: <$ty as $crate::FromParam>::from_param(cx, $id),)* }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::{Cx, EffectSpec, Is, Options, Param, ParamKind, RasterCx, Value, When};

    crate::options! {
        enum Mode { Add = ("add", "Add"), Screen = ("screen", "Screen") }
    }

    const MODES: [(&str, &str); 2] = [("add", "Add"), ("screen", "Screen")];

    params! {
        struct Glow {
            radius: f64 = slider("Radius", 20.0, 0.0..=200.0),
            gain: f64 = slider("Gain", 1.0, 0.0..=1000.0).soft(0.01..=10.0).log(),
            "Colour" {
                tint: [f32; 4] = color("Tint", [1.0, 0.5, 0.25, 1.0]),
                mode: Mode = choice("Mode", Mode::Screen),
            }
            on: bool = checkbox("Enabled", true),
            occluder: crate::LayerParam = layer("Occluder"),
        }
    }

    #[test]
    fn one_declaration_gives_the_parameter_list_with_group_ids_and_a_struct_read_by_those_ids() {
        assert_eq!(Glow::IDS, ["radius", "gain", "Colour/tint", "Colour/mode", "on", "occluder"]);
        let spec = EffectSpec::new("glow", "Glow", "Stylize").params(Glow::params());
        assert_eq!(spec.params[1], Param::slider("gain", "Gain", 1.0, 0.0..=1000.0).soft(0.01..=10.0).log());
        assert_eq!(spec.params[2], Param::color("Colour/tint", "Tint", [1.0, 0.5, 0.25, 1.0]));
        assert_eq!(spec.params[3], Param::choice("Colour/mode", "Mode", &MODES, "screen"));
        let params = BTreeMap::from([
            ("radius".to_string(), Value::Number(12.5)),
            ("gain".to_string(), Value::Number(3.0)),
            ("Colour/tint".to_string(), Value::List(vec![0.25, 0.5, 0.75, 1.0])),
            ("Colour/mode".to_string(), Value::Text("add".into())),
            ("on".to_string(), Value::Bool(false)),
            ("occluder".to_string(), Value::Bool(true)),
        ]);
        let glow = Glow::read(&Cx::new(RasterCx { params, ..Default::default() }));
        assert_eq!((glow.radius, glow.gain, glow.tint, glow.mode, glow.on), (12.5, 3.0, [0.25, 0.5, 0.75, 1.0], Mode::Add, false));
        assert_eq!(glow.occluder, crate::LayerParam { id: "occluder", connected: true });
    }

    params! {
        struct Nothing {}
    }

    params! {
        struct Saved {
            kind as "type": Mode = choice("Type", Mode::Screen),
            "Core" {
                core_gain as "gain": f64 = slider("Core Gain", 1.0, 0.0..=4.0),
                shape as "type": Mode = choice("Shape", Mode::Add),
            },
            "Glow" {
                glow_gain as "gain": f64 = slider("Glow Gain", 2.0, 0.0..=4.0),
            }
            "Empty" {}
            last: bool = checkbox("Last", true),
        }
    }

    #[test]
    fn a_reversed_hard_range_is_refused_with_the_effect_and_parameter_id() {
        let spec = EffectSpec::new("glow", "Glow", "Stylize").param(Param::slider("gain", "Gain", 1.0, 10.0..=1.0));
        assert_eq!(spec.check(), Err("effect `glow`: parameter `gain` has the range 10..=1; give the smaller end first".to_string()));
        assert_eq!(EffectSpec::new("glow", "Glow", "Stylize").params(Glow::params()).check(), Ok(()));
    }

    #[test]
    fn a_curve_default_or_value_that_breaks_the_point_rules_is_refused_and_a_good_one_is_cleaned() {
        let spec = EffectSpec::new("tone", "Tone", "Color").param(Param::curve("curve", "Curve", &[[0.0, 0.0]]));
        assert_eq!(spec.check(), Err("effect `tone`: parameter `curve`: the default a curve has 2 to 64 points, not 1".to_string()));
        let grade = Param::curve("grade", "Grade", &[[0.0, 0.0], [1.0, 1.0]]).channels();
        assert_eq!(grade.fit(Value::Text("0,0 1,1".into())), Err("parameter `grade`: 4 curve(s) separated by `|`, not 1".to_string()));
        assert_eq!(
            grade.fit(Value::Text("1,1 0,0|0,0 1,1|0,0 1,1|0,0.5 1,1".into())),
            Ok(Value::Text("0,0 1,1 | 0,0 1,1 | 0,0 1,1 | 0,0.5 1,1".into()))
        );
    }

    #[test]
    fn a_preset_with_an_unknown_id_or_a_value_of_the_wrong_kind_is_refused_with_its_name_and_the_id() {
        let spec = || EffectSpec::new("glow", "Glow", "Stylize").param(Param::slider("radius", "Radius", 20.0, 0.0..=200.0));
        let misspelt = spec().preset("Wide", [("radus", Value::Number(80.0))]);
        assert_eq!(misspelt.check(), Err(r#"effect `glow`: preset `Wide` sets `radus`, which is not one of its parameters ["radius"]"#.to_string()));
        let text = spec().preset("Wide", [("radius", Value::Text("80".into()))]);
        assert_eq!(text.check(), Err(r#"effect `glow`: preset `Wide`: parameter `radius` takes a number, not the text "80""#.to_string()));
        assert_eq!(spec().preset("Wide", [("radius", Value::Number(80.0))]).check(), Ok(()));
    }

    #[test]
    fn a_field_states_its_saved_id_and_empty_structs_groups_and_trailing_commas_parse() {
        assert!(Nothing::IDS.is_empty() && Nothing::params().is_empty());
        let _ = Nothing::read(&Cx::new(RasterCx::default()));
        assert_eq!(Saved::IDS, ["type", "Core/gain", "Core/type", "Glow/gain", "last"]);
        assert_eq!(Saved::params()[3], Param::slider("Glow/gain", "Glow Gain", 2.0, 0.0..=4.0));
        let params = BTreeMap::from([
            ("type".to_string(), Value::Text("add".into())),
            ("Core/gain".to_string(), Value::Number(3.0)),
            ("Core/type".to_string(), Value::Text("screen".into())),
            ("Glow/gain".to_string(), Value::Number(0.5)),
            ("last".to_string(), Value::Bool(false)),
        ]);
        let saved = Saved::read(&Cx::new(RasterCx { params, ..Default::default() }));
        assert_eq!((saved.kind, saved.core_gain, saved.shape, saved.glow_gain, saved.last), (Mode::Add, 3.0, Mode::Screen, 0.5, false));
    }

    #[test]
    fn a_parameter_id_that_would_break_the_property_tree_is_refused_with_the_rule_it_breaks() {
        let with = |id: &str| EffectSpec::new("glow", "Glow", "Stylize").param(Param::checkbox(id, "On", true)).check();
        let deep = vec!["a"; 10_000].join("/");
        assert_eq!(
            with(&deep),
            Err("effect `glow`: parameter id `a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/a/…` is 19999 bytes long; at most 256 are allowed".into())
        );
        assert_eq!(
            with("a/b/c/d/e/f/g/h/i"),
            Err("effect `glow`: parameter id `a/b/c/d/e/f/g/h/i` nests 9 levels deep; at most 8 are allowed".into())
        );
        assert_eq!(with("edges//on"), Err("effect `glow`: parameter id `edges//on` has an empty part; each part between `/` needs a name".into()));
        assert_eq!(
            with("#1/on"),
            Err("effect `glow`: parameter id `#1/on` has a part starting with `#`, which property paths read as an index or a uid; start it with another character".into())
        );
        assert_eq!(
            with("glow/@7"),
            Err("effect `glow`: parameter id `glow/@7` has a part starting with `@`, which property paths read as an index or a uid; start it with another character".into())
        );
        assert_eq!(with("glow/o\nn"), Err("effect `glow`: parameter id `glow/o\nn` contains a control character; use printable characters".into()));
        assert_eq!(with("Phosphor Glow/glow"), Ok(()));
        assert_eq!(with("a/b/c/d/e/f/g/Glow & Rays (2) #1"), Ok(()));
        let twice = EffectSpec::new("glow", "Glow", "Stylize").params([Param::checkbox("on", "On", true), Param::checkbox("on", "Again", false)]);
        assert_eq!(twice.check(), Err("effect `glow` declares the parameter id `on` twice; give each parameter its own id".into()));
        let many = EffectSpec::new("glow", "Glow", "Stylize").params((0..513).map(|i| Param::checkbox(&format!("p{i}"), "On", true)));
        assert_eq!(many.check(), Err("effect `glow` declares 513 parameters; at most 512 are allowed".into()));
        assert_eq!(many.check_bounded(false), Ok(()));
        assert_eq!(
            EffectSpec::new("glow", "Glow", "Stylize").param(Param::checkbox("a//b", "On", true)).check_bounded(false),
            Err("effect `glow`: parameter id `a//b` has an empty part; each part between `/` needs a name".into())
        );
    }

    #[test]
    fn a_condition_must_name_another_parameter_whose_kind_it_can_test_and_is_read_from_the_current_values() {
        let spec = |is: crate::Is| {
            EffectSpec::new("fx", "Fx", "Probe")
                .param(Param::int("mode", "Mode", 0, 0..=1))
                .param(Param::checkbox("on", "On", true))
                .param(Param::slider("soft", "Soft", 1.0, 0.0..=2.0).visible_when("mode", is))
                .check_bounded(false)
        };
        assert_eq!(spec(crate::Is::Equals(1.0)), Ok(()));
        assert!(spec(crate::Is::On).unwrap_err().contains("parameter `soft` depends on `mode`, which is not another of its parameters"));
        let lone = EffectSpec::new("fx", "Fx", "Probe").param(Param::slider("soft", "Soft", 1.0, 0.0..=2.0).enabled_when("on", crate::Is::On));
        assert!(lone.check_bounded(false).is_err());

        let soft = Param::slider("soft", "Soft", 1.0, 0.0..=2.0).visible_when("mode", crate::Is::NotEquals(0.0)).enabled_when("on", crate::Is::On);
        let values = |mode: f64, on: bool| move |id: &str| Some(if id == "mode" { Value::Number(mode) } else { Value::Bool(on) });
        assert_eq!([soft.visible(values(0.0, true)), soft.visible(values(1.0, true)), soft.enabled(values(1.0, false))], [false, true, false]);
        let wire = serde_json::to_value(&soft).unwrap();
        assert_eq!(wire["visible_when"], serde_json::json!({"param": "mode", "is": {"not_equals": 0.0}}));
        assert_eq!(serde_json::from_value::<Param>(wire).unwrap(), soft);
        let old: Param = serde_json::from_str(r#"{"id": "soft", "name": "Soft", "kind": "checkbox", "default": true}"#).unwrap();
        assert_eq!((old.visible_when, old.enabled_when), (None, None));
    }

    params! {
        struct Lumen {
            blend: Mode = choice("Blend", Mode::Screen),
            rays: i64 = int("Rays", 6, 1..=64),
            cache_key: String = text("Cache key", "").hidden(),
        }
    }

    #[test]
    fn a_choice_is_read_by_id_after_its_options_are_reordered() {
        let spec = EffectSpec::new("lumen", "Lumen", "Light").params(Lumen::params());
        assert_eq!(spec.check(), Ok(()));
        let saved = spec.defaults([1.0, 1.0]);
        assert_eq!(saved["blend"], Value::Text("screen".into()));
        let mut reordered = spec.params[0].clone();
        let ParamKind::Choice { options, .. } = &mut reordered.kind else { unreachable!() };
        options.reverse();
        options[0].label = "Brighten".into();
        let fitted = reordered.fit(saved["blend"].clone());
        assert_eq!(fitted, Ok(Value::Text("screen".into())));
        let params = BTreeMap::from([("blend".to_string(), fitted.unwrap_or(Value::Bool(false)))]);
        assert_eq!(Lumen::read(&Cx::new(RasterCx { params, ..Default::default() })).blend, Mode::Screen);
        assert_eq!(
            spec.params[0].fit(Value::Text("lighten".into())),
            Err(r#"parameter `blend` takes one of the option ids ["add", "screen"], not the text "lighten""#.into())
        );
        assert!(spec.params[0].fit(Value::Number(1.0)).is_err());
        let unknown = BTreeMap::from([("blend".to_string(), Value::Text("gone".into()))]);
        assert_eq!(Lumen::read(&Cx::new(RasterCx { params: unknown, ..Default::default() })).blend, Mode::Add);
        assert_eq!((Mode::from_id("screen"), Mode::Screen.id()), (Some(Mode::Screen), "screen"));
    }

    #[test]
    fn a_reordered_choice_keeps_saved_projects() {
        let look = |options: &[(&str, &str)]| Param::choice("look", "Look", options, "soft");
        let before = look(&[("soft", "Soft"), ("hard", "Hard"), ("glow", "Glow")]);
        let saved = before.fit(Value::Text("hard".into()));
        assert_eq!(saved, Ok(Value::Text("hard".into())));
        let after = look(&[("glow", "Glow"), ("soft", "Soft"), ("hard", "Hard")]);
        assert_eq!(after.load(saved.unwrap_or(Value::Bool(false)), [1.0, 1.0]), (Value::Text("hard".into()), None));
        assert_eq!(after.load(Value::Number(1.0), [1.0, 1.0]), (Value::Text("soft".into()), None));
        let (value, warning) = after.load(Value::Number(3.0), [1.0, 1.0]);
        assert_eq!(value, Value::Text("soft".into()));
        assert!(warning.is_some_and(|warning| warning.ends_with("it loads as its default")));
        let (value, warning) = after.load(Value::Text("gone".into()), [1.0, 1.0]);
        assert_eq!((value, warning.is_some()), (Value::Text("soft".into()), true));
    }

    #[test]
    fn an_unknown_choice_default_or_duplicate_option_id_is_refused() {
        let with = |param: Param| EffectSpec::new("fx", "Fx", "Probe").param(param).check();
        assert_eq!(
            with(Param::choice("mode", "Mode", &MODES, "lighten")),
            Err(r#"effect `fx`: parameter `mode` has the default `lighten`, which is not one of its option ids ["add", "screen"]"#.into())
        );
        assert!(with(Param::choice("mode", "Mode", &[], "")).is_err());
        assert_eq!(
            with(Param::choice("mode", "Mode", &[("add", "Add"), ("add", "Plus")], "add")),
            Err("effect `fx`: parameter `mode` lists the option id `add` twice; give each option its own id".into())
        );
        assert_eq!(
            with(Param { kind: ParamKind::Int { default: 3, min: 5, max: 1 }, ..Param::int("rays", "Rays", 3, 1..=5) }),
            Err("effect `fx`: parameter `rays` has the range 5..=1; give the smaller end first".into())
        );
        assert_eq!(
            with(Param::int("rays", "Rays", 70, 1..=64)),
            Err("effect `fx`: parameter `rays` has the default 70, outside its range 1..=64".into())
        );
        assert_eq!(with(Param::choice("mode", "Mode", &MODES, "add")), Ok(()));
        let preset = EffectSpec::new("fx", "Fx", "Probe")
            .param(Param::choice("mode", "Mode", &MODES, "add"))
            .preset("Odd", [("mode", Value::Text("x".into()))]);
        assert!(preset.check().is_err());
    }

    #[test]
    fn an_int_is_rounded_and_clamped_into_its_range() {
        let rays = Param::int("rays", "Rays", 6, 1..=64);
        let fit = |n: f64| rays.fit(Value::Number(n));
        assert_eq!([fit(2.4), fit(-3.0), fit(1e9), fit(f64::INFINITY)], [2.0, 1.0, 64.0, 64.0].map(|n| Ok(Value::Number(n))));
        assert!(fit(f64::NAN).unwrap_err().contains("takes a whole number"));
        let params = BTreeMap::from([("rays".to_string(), Value::Number(7.6))]);
        assert_eq!(Lumen::read(&Cx::new(RasterCx { params, ..Default::default() })).rays, 8);
        assert_eq!(EffectSpec::new("lumen", "Lumen", "Light").params(Lumen::params()).defaults([1.0, 1.0])["rays"], Value::Number(6.0));
    }

    #[test]
    fn is_choice_holds_only_for_that_id() {
        let when = |is: Is| When { param: "blend".into(), is };
        let screen = Value::Text("screen".into());
        let add = Value::Text("add".into());
        assert!(when(Is::Choice("screen".into())).holds(Some(&screen)));
        assert!(!when(Is::Choice("screen".into())).holds(Some(&add)));
        assert!(!when(Is::Choice("screen".into())).holds(Some(&Value::Number(1.0))));
        assert!(!when(Is::Choice("screen".into())).holds(None));
        assert!(when(Is::NotChoice("screen".into())).holds(Some(&add)));
        assert!(!when(Is::NotChoice("screen".into())).holds(Some(&screen)));
        let spec = |is: Is| {
            EffectSpec::new("fx", "Fx", "Probe")
                .param(Param::choice("blend", "Blend", &MODES, "add"))
                .param(Param::slider("soft", "Soft", 1.0, 0.0..=2.0).visible_when("blend", is))
                .check()
        };
        assert_eq!(spec(Is::Choice("screen".into())), Ok(()));
        assert!(spec(Is::Choice("lighten".into())).is_err());
        assert!(spec(Is::Equals(1.0)).is_err());
    }

    #[test]
    fn a_hidden_param_travels_on_the_wire_and_others_omit_the_flag() {
        let params = Lumen::params();
        assert!(params[2].hidden && !params[1].hidden);
        let wire = serde_json::to_value(&params).unwrap_or_default();
        assert_eq!((wire[2]["hidden"].as_bool(), wire[1].get("hidden")), (Some(true), None));
        assert_eq!(wire[0]["options"][1], serde_json::json!({"id": "screen", "label": "Screen"}));
        assert_eq!(serde_json::from_value::<Vec<Param>>(wire).ok(), Some(params));
        let params = BTreeMap::from([(Lumen::IDS[2].to_string(), Value::Text("k1".into()))]);
        assert_eq!(Lumen::read(&Cx::new(RasterCx { params, ..Default::default() })).cache_key, "k1");
    }
}
