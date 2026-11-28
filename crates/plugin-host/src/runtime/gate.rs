use craft_plugin::{CoreHostCall, DocHostCall, RasterHostCall, SceneHostCall, TimeReadsHostCall};
use craft_plugin::{EffectSpec, HostCall, Permission, Place, Read, Root};

use super::serve::Identity;
use crate::host::{Access, CallHost, Origin};

fn access(call: &HostCall, host: &CallHost, plugin: &Identity, origin: Origin) -> Access {
    match call {
        HostCall::Core(CoreHostCall::Start { .. })
        | HostCall::Core(CoreHostCall::Task { .. })
        | HostCall::Core(CoreHostCall::Cancel { .. })
        | HostCall::Core(CoreHostCall::Progress { .. }) => Access::Free,
        HostCall::TimeReads(TimeReadsHostCall::Frame { .. }) if origin == Origin::Render => Access::Refused(
            "an effect cannot render a frame while it renders; read another layer through a layer parameter (cx.layer) instead".into(),
        ),
        HostCall::TimeReads(TimeReadsHostCall::Audio { .. }) if origin == Origin::Render => {
            Access::Refused("an effect cannot read audio while it renders; read it in a task and pass what the effect needs as a parameter".into())
        }
        HostCall::TimeReads(TimeReadsHostCall::Frame { .. }) | HostCall::TimeReads(TimeReadsHostCall::Audio { .. }) => {
            Access::Needs(vec![Permission::DocumentRead])
        }
        HostCall::Core(CoreHostCall::DataSet { .. }) if origin == Origin::Render => {
            Access::Refused("an effect cannot write data while it renders; write it from a command, panel or task".into())
        }
        HostCall::Core(CoreHostCall::DataGet { place: Place::Project | Place::Layer(_), .. }) if origin == Origin::Render => {
            Access::Refused("an effect reads only its own layer's data (cx.layer_data), so its cached frames redraw when that data changes".into())
        }
        HostCall::Core(CoreHostCall::DataGet { place: Place::OwnLayer, .. })
        | HostCall::Core(CoreHostCall::DataSet { place: Place::OwnLayer, .. })
            if origin != Origin::Render =>
        {
            Access::Refused("only a rendering effect has its own layer; name the layer with Place::Layer(id)".into())
        }
        HostCall::Core(CoreHostCall::DataGet { .. }) => Access::Needs(vec![Permission::DocumentRead]),
        HostCall::Core(CoreHostCall::DataSet { .. }) => Access::Needs(vec![Permission::DocumentWrite]),
        HostCall::Core(CoreHostCall::PickFile { .. }) if origin != Origin::Interactive => {
            Access::Refused("a file can be picked only from a panel or a command".into())
        }
        HostCall::Core(CoreHostCall::Form { .. }) if origin != Origin::Interactive => {
            Access::Refused("a form can open only from a panel or a command".into())
        }
        HostCall::Core(CoreHostCall::PickFile { .. }) | HostCall::Core(CoreHostCall::Form { .. }) => Access::Free,
        HostCall::Core(CoreHostCall::CommandState { .. }) if origin == Origin::Render => {
            Access::Refused("a command can be turned on or off only from a panel, a command, a tool or a task".into())
        }
        HostCall::Core(CoreHostCall::ShowPanel { .. }) | HostCall::Core(CoreHostCall::ClosePanel { .. }) if origin == Origin::Render => {
            Access::Refused("a panel can open or close only from a panel, a command, a tool or a task".into())
        }
        HostCall::Core(CoreHostCall::ShowPanel { .. })
        | HostCall::Core(CoreHostCall::ClosePanel { .. })
        | HostCall::Core(CoreHostCall::CommandState { .. }) => Access::Free,
        HostCall::Core(CoreHostCall::ReadFile { root: Root::User, path, .. })
        | HostCall::Core(CoreHostCall::ListFiles { root: Root::User, path })
            if plugin.picked(path, false) =>
        {
            Access::Free
        }
        HostCall::Core(CoreHostCall::WriteFile { root: Root::User, path }) if plugin.picked(path, true) => Access::Free,
        HostCall::Core(CoreHostCall::Log { .. })
        | HostCall::Core(CoreHostCall::Notify { .. })
        | HostCall::Raster(RasterHostCall::Layer { .. })
        | HostCall::Raster(RasterHostCall::File { .. })
        | HostCall::TimeReads(TimeReadsHostCall::LayerAt { .. })
        | HostCall::TimeReads(TimeReadsHostCall::Source { .. })
        | HostCall::Raster(RasterHostCall::Masks)
        | HostCall::Raster(RasterHostCall::MaskCoverage { .. })
        | HostCall::Raster(RasterHostCall::Aux { .. })
        | HostCall::Scene(SceneHostCall::Scene)
        | HostCall::Scene(SceneHostCall::SceneAt { .. })
        | HostCall::Scene(SceneHostCall::Placement { .. }) => Access::Free,
        HostCall::Core(CoreHostCall::CacheGet { .. })
        | HostCall::Core(CoreHostCall::CachePut { .. })
        | HostCall::Core(CoreHostCall::CacheRemove { .. })
        | HostCall::Core(CoreHostCall::CacheHas { .. })
        | HostCall::Core(CoreHostCall::UploadImage { .. }) => Access::Free,
        HostCall::TimeReads(TimeReadsHostCall::ParamsAt { .. })
        | HostCall::Core(CoreHostCall::RemoveImage { .. })
        | HostCall::Core(CoreHostCall::Locale)
        | HostCall::Core(CoreHostCall::Cancelled) => Access::Free,
        HostCall::Core(CoreHostCall::ClipboardRead) | HostCall::Core(CoreHostCall::ClipboardWrite { .. }) => {
            Access::Needs(vec![Permission::Clipboard])
        }
        HostCall::Core(CoreHostCall::Command { id, params }) => host.core_ref().access(id, params),
        HostCall::Doc(DocHostCall::Read { .. }) | HostCall::Doc(DocHostCall::Edit { .. }) => super::doc::access(call, host.core_ref(), origin),
        HostCall::Core(CoreHostCall::ReadFile { root: Root::User, .. }) | HostCall::Core(CoreHostCall::ListFiles { root: Root::User, .. }) => {
            Access::Needs(vec![Permission::FilesRead])
        }
        HostCall::Core(CoreHostCall::WriteFile { root: Root::User, .. }) => Access::Needs(vec![Permission::FilesWrite]),
        HostCall::Core(CoreHostCall::WriteFile { root: Root::Bundle, .. }) => Access::Refused("the plugin folder is read-only".into()),
        HostCall::Core(CoreHostCall::ReadFile { .. })
        | HostCall::Core(CoreHostCall::ListFiles { .. })
        | HostCall::Core(CoreHostCall::WriteFile { .. }) => Access::Free,
    }
}

fn undeclared(call: &HostCall, spec: &EffectSpec) -> Option<String> {
    let needs: Vec<Read> = match call {
        HostCall::Raster(RasterHostCall::Aux { channels, .. }) => channels.iter().cloned().map(Read::Aux).collect(),
        HostCall::Raster(RasterHostCall::File { param }) => vec![Read::File(craft_plugin::ParamRef(param.clone()))],
        HostCall::Scene(SceneHostCall::Scene) | HostCall::Scene(SceneHostCall::Placement { time: None, .. }) => vec![Read::Scene],
        HostCall::Scene(SceneHostCall::SceneAt { .. }) | HostCall::Scene(SceneHostCall::Placement { time: Some(_), .. }) => {
            vec![Read::Scene, Read::OtherFrames]
        }
        HostCall::TimeReads(TimeReadsHostCall::LayerAt { .. }) | HostCall::TimeReads(TimeReadsHostCall::Source { .. }) => vec![Read::OtherFrames],
        HostCall::TimeReads(TimeReadsHostCall::ParamsAt { .. }) if spec.reads.contains(&Read::ParamHistory) => Vec::new(),
        HostCall::TimeReads(TimeReadsHostCall::ParamsAt { .. }) => vec![Read::OtherFrames],
        _ => Vec::new(),
    };
    let missing: Vec<Read> = needs.into_iter().filter(|read| !spec.reads.contains(read)).collect();
    let channels: Vec<String> =
        missing.iter().filter_map(|read| if let Read::Aux(channel) = read { Some(format!("Channel::{channel:?}")) } else { None }).collect();
    let mut declare = String::new();
    if missing.contains(&Read::Scene) {
        declare.push_str(".reads_scene()");
    }
    if missing.contains(&Read::OtherFrames) {
        declare.push_str(".reads_other_frames()");
    }
    if !channels.is_empty() {
        declare.push_str(&format!(".reads_aux([{}])", channels.join(", ")));
    }
    for read in &missing {
        if let Read::File(param) = read {
            declare.push_str(&format!(".reads([Read::File(ParamRef(\"{}\".into()))])", param.0));
        }
    }
    (!declare.is_empty()).then_some(declare)
}

pub(crate) fn check(call: &HostCall, host: &CallHost, plugin: &Identity, origin: Origin) -> Result<(), String> {
    if let Some(spec) = host.effect()
        && let Some(missing) = undeclared(call, spec)
    {
        return Err(format!(
            "refused: effect `{}` must declare `{missing}` in its EffectSpec to read this, so its cached frames redraw when it changes",
            spec.id
        ));
    }
    let grants = &plugin.grants;
    match access(call, host, plugin, origin) {
        Access::Free => Ok(()),
        Access::Refused(why) => Err(format!("refused: {why}")),
        Access::Needs(needed) => {
            match needed.iter().find(|p| !grants.contains(p) && !(**p == Permission::DocumentRead && grants.contains(&Permission::DocumentWrite))) {
                None => Ok(()),
                Some(missing) => {
                    Err(format!("permission denied: this plugin does not have `{missing}`; add \"{missing}\" to `permissions` in plugin.json"))
                }
            }
        }
    }
}
