use std::fmt::Display;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::abi::{Buffer, call_host};
use crate::effect::{Image, image_of};
use crate::wire::{
    AudioDesc, AudioRequest, CoreHostCall, FileError, Form, FrameRequest, HostCall, LogLevel, Outcome, PickFile, Place, ReadFailed, Root, TaskState,
    TimeReadsHostCall, Value,
};
use crate::{Error, Result};

pub fn call<T: DeserializeOwned>(call: &HostCall, bulk: &[u8]) -> Result<(T, Buffer)> {
    let request = serde_json::to_vec(call)?;
    let (reply, bulk) = call_host(&request, bulk);
    let outcome: Outcome<T> = serde_json::from_slice(reply.bytes())?;
    std::result::Result::<T, String>::from(outcome).map(|value| (value, bulk)).map_err(Error)
}

pub fn log(level: LogLevel, message: impl Display) {
    let _ = call::<serde_json::Value>(&HostCall::Core(CoreHostCall::Log { level, message: message.to_string() }), &[]);
}

pub fn info(message: impl Display) {
    log(LogLevel::Info, message)
}

pub fn notify(message: impl Display) {
    let _ = call::<serde_json::Value>(&HostCall::Core(CoreHostCall::Notify { message: message.to_string() }), &[]);
}

/// The app's locale, such as `en`, `de` or `pt-BR`. Text written with [`crate::tr`] or as `"@key"` is already translated;
/// read this only to format numbers, dates or other text the plugin makes itself.
pub fn locale() -> String {
    call::<String>(&HostCall::Core(CoreHostCall::Locale), &[]).map_or_else(|_| "en".to_string(), |(locale, _)| locale)
}

pub fn command(id: &str, params: impl Serialize) -> Result<serde_json::Value> {
    let params = serde_json::to_value(params)?;
    call(&HostCall::Core(CoreHostCall::Command { id: id.into(), params }), &[]).map(|(value, _)| value)
}

pub fn read_file(root: Root, path: &str) -> std::result::Result<Vec<u8>, FileError> {
    match call::<Option<ReadFailed>>(&HostCall::Core(CoreHostCall::ReadFile { root, path: path.into(), error_kind: Some(true) }), &[]) {
        Ok((None, bulk)) => Ok(bulk.bytes().to_vec()),
        Ok((Some(read), _)) => Err(read.failed),
        Err(error) => Err(FileError::from_reply(error.0)),
    }
}

pub fn write_file(root: Root, path: &str, bytes: &[u8]) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::WriteFile { root, path: path.into() }), bytes).map(|_| ())
}

pub fn cache_get(key: &str) -> Option<Vec<u8>> {
    let (found, bulk) = call::<bool>(&HostCall::Core(CoreHostCall::CacheGet { key: key.into() }), &[]).ok()?;
    found.then(|| bulk.bytes().to_vec())
}

pub fn cache_put(key: &str, bytes: &[u8]) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::CachePut { key: key.into() }), bytes).map(|_| ())
}

pub fn cache_has(key: &str) -> bool {
    call::<bool>(&HostCall::Core(CoreHostCall::CacheHas { key: key.into() }), &[]).is_ok_and(|(found, _)| found)
}

pub fn cache_remove(key: &str) {
    let _ = call::<serde_json::Value>(&HostCall::Core(CoreHostCall::CacheRemove { key: key.into() }), &[]);
}

pub fn list_files(root: Root, path: &str) -> Result<Vec<String>> {
    call(&HostCall::Core(CoreHostCall::ListFiles { root, path: path.into() }), &[]).map(|(names, _)| names)
}

pub fn start(task: &str, args: impl Serialize) -> Result<u64> {
    let args = serde_json::to_value(args)?;
    call(&HostCall::Core(CoreHostCall::Start { task: task.into(), args }), &[]).map(|(id, _)| id)
}

pub fn task(id: u64) -> Result<TaskState> {
    call(&HostCall::Core(CoreHostCall::Task { id }), &[]).map(|(state, _)| state)
}

pub fn cancel(id: u64) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::Cancel { id }), &[]).map(|_| ())
}

pub fn frame(request: FrameRequest) -> Result<Image> {
    let (desc, buffer) = call::<crate::wire::ImageDesc>(&HostCall::TimeReads(TimeReadsHostCall::Frame { request }), &[])?;
    image_of(desc, buffer).ok_or_else(|| Error("the app returned an empty frame".into()))
}

pub struct Audio {
    pub channels: u32,
    pub rate: u32,
    pub samples: Vec<f32>,
}

pub fn audio(request: AudioRequest) -> Result<Audio> {
    let (desc, bulk) = call::<AudioDesc>(&HostCall::TimeReads(TimeReadsHostCall::Audio { request }), &[])?;
    let samples = bytemuck_floats(bulk.bytes());
    Ok(Audio { channels: desc.channels, rate: desc.rate, samples })
}

fn bytemuck_floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|chunk| f32::from_le_bytes(*chunk)).collect()
}

pub fn pick_file(request: PickFile) -> Result<Option<String>> {
    call(&HostCall::Core(CoreHostCall::PickFile { request }), &[]).map(|(path, _)| path)
}

pub fn form(form: Form) -> Result<Option<std::collections::BTreeMap<String, Value>>> {
    call(&HostCall::Core(CoreHostCall::Form { form }), &[]).map(|(values, _)| values)
}

pub fn show_panel(panel: &str) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::ShowPanel { panel: panel.into(), instance: None }), &[]).map(drop)
}

pub fn show_panel_for(panel: &str, instance: &str) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::ShowPanel { panel: panel.into(), instance: Some(instance.into()) }), &[]).map(drop)
}

pub fn close_panel(panel: &str, instance: Option<&str>) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::ClosePanel { panel: panel.into(), instance: instance.map(str::to_string) }), &[])
        .map(drop)
}

pub fn command_state(command: &str, enabled: bool, checked: Option<bool>) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::CommandState { command: command.into(), enabled, checked }), &[]).map(drop)
}

pub const MAX_IMAGE_SIDE: u32 = 8192;

pub fn upload_image(key: &str, width: u32, height: u32, rgba8: &[u8]) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(Error(format!("an image is 1 to {MAX_IMAGE_SIDE} pixels on a side, not {width}x{height}")));
    }
    if rgba8.len() != width as usize * height as usize * 4 {
        return Err(Error(format!("a {width}x{height} image has {} bytes, not {}", width as usize * height as usize * 4, rgba8.len())));
    }
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::UploadImage { key: key.into(), width, height }), rgba8).map(|_| ())
}

pub fn remove_image(key: &str) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::RemoveImage { key: key.into() }), &[]).map(|_| ())
}

pub fn clipboard() -> Result<String> {
    call(&HostCall::Core(CoreHostCall::ClipboardRead), &[]).map(|(text, _)| text)
}

pub fn set_clipboard(text: &str) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::ClipboardWrite { text: text.into() }), &[]).map(|_| ())
}

pub fn data(place: Place, key: &str) -> Result<Option<Vec<u8>>> {
    let (found, bulk) = call::<bool>(&HostCall::Core(CoreHostCall::DataGet { place, key: key.into() }), &[])?;
    Ok(found.then(|| bulk.bytes().to_vec()))
}

pub fn set_data(place: Place, key: &str, value: &[u8]) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::DataSet { place, key: key.into(), remove: false }), value).map(|_| ())
}

pub fn remove_data(place: Place, key: &str) -> Result<()> {
    call::<serde_json::Value>(&HostCall::Core(CoreHostCall::DataSet { place, key: key.into(), remove: true }), &[]).map(|_| ())
}
