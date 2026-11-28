use std::collections::HashMap;

use craft_plugin_host::PluginImage;

/// Textures of the images plugins keep, one per plugin and key, uploaded again only when the image changes.
#[derive(Default)]
pub struct Images {
    textures: HashMap<(String, String), (u64, egui::TextureHandle)>,
}

impl Images {
    /// The texture of `plugin`'s image `key`; `image` is what the plugin holds under that key now.
    pub fn texture(&mut self, ctx: &egui::Context, plugin: &str, key: &str, image: Option<&PluginImage>) -> Option<egui::TextureId> {
        let slot = (plugin.to_string(), key.to_string());
        let size = image.map(|image| [image.width as usize, image.height as usize]);
        let Some((image, size)) = image.zip(size).filter(|(image, size)| image.rgba.len() == size[0] * size[1] * 4) else {
            self.textures.remove(&slot);
            return None;
        };
        if let Some((generation, texture)) = self.textures.get(&slot)
            && *generation == image.generation
        {
            return Some(texture.id());
        }
        let pixels = egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba);
        let texture = ctx.load_texture(format!("plugin.{plugin}.{key}"), pixels, egui::TextureOptions::LINEAR);
        let id = texture.id();
        self.textures.insert(slot, (image.generation, texture));
        Some(id)
    }

    /// Drops the textures of every plugin `loaded` does not name.
    pub fn prune(&mut self, loaded: impl Fn(&str) -> bool) {
        self.textures.retain(|(plugin, _), _| loaded(plugin));
    }
}
