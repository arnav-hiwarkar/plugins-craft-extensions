use std::sync::Arc;

use craft_plugin::{Contributions, Param, ParamKind, Read, Value as Wire};

use crate::lifecycle::Loaded;

pub trait ParamValues {
    type Value;

    fn to_wire(&self, param: &Param, value: &Self::Value) -> Wire;

    fn from_wire(param: &Param, value: Wire) -> Option<Self::Value>;
}

/// Says which reads of its profile the app answers.
pub trait Offer: Send + Sync {
    fn offers(&self, read: &Read) -> bool;
}

/// The app's registry of rendering effects: the raster profile.
pub trait RasterRegistry: Offer {
    fn supports(&self, kind: &ParamKind) -> bool;

    fn register(&self, loaded: &Arc<Loaded>);

    fn unregister(&self, plugin: &str);
}

/// Refuses a plugin whose effects use a param kind `registry` does not support, naming the first one.
pub fn admit(registry: &dyn RasterRegistry, contributions: &Contributions) -> Result<(), String> {
    let refused = contributions
        .effects
        .iter()
        .flat_map(|effect| effect.params.iter().map(move |param| (effect, param)))
        .find(|(_, param)| !registry.supports(&param.kind));
    match refused {
        Some((effect, param)) => Err(format!(
            "effect `{}` parameter `{}` is a {} control, which this app does not offer; remove it or use another kind",
            effect.id,
            param.id,
            kind_name(&param.kind)
        )),
        None => Ok(()),
    }
}

fn kind_name(kind: &ParamKind) -> String {
    serde_json::to_value(kind).ok().and_then(|value| value.get("kind")?.as_str().map(str::to_string)).unwrap_or_default()
}
