//! The settings of extensions (`contributes.settings`): what was changed from the default is kept in
//! `<data>/extension-storage/<ext>/settings.json`, by the setting's id. `storage.*` has no scope that leads there.

use std::path::PathBuf;

use baton_core::Core;
use baton_ext::manifest::Contributions;
use baton_ext::settings::{SettingSpec, resolve};
use serde_json::{Map, Value};
use tokio::sync::OwnedMutexGuard;

use crate::ext::find_installed;
use crate::ext_storage::{StorageManager, load_map, save_map};

/// The value of every setting. They stay as they are until this is dropped, so whoever gets it can pass them on before
/// a newer value overtakes them.
pub(crate) struct Settings {
    pub values: Map<String, Value>,
    pub _lock: OwnedMutexGuard<()>,
}

/// Of an installed extension, a disabled one too. Without settings, or without code, there are none.
pub(crate) async fn specs(core: &Core, ext: &str) -> Result<Vec<SettingSpec>, String> {
    let entry = find_installed(core, ext).await?;
    Ok(Contributions::read(&entry.manifest.contributes)?.map(|found| found.settings).unwrap_or_default())
}

/// `ext` must be installed: its id becomes part of the path.
pub(crate) async fn read(core: &Core, storage: &StorageManager, ext: &str, specs: Vec<SettingSpec>) -> Result<Settings, String> {
    let path = path(core, ext);
    let lock = storage.file_lock(&path).lock_owned().await;
    blocking(move || Ok(Settings { values: resolve(&specs, &load_map(&path)?), _lock: lock })).await
}

/// `None` for the default. Gives all values if this one is another one now.
pub(crate) async fn set(core: &Core, storage: &StorageManager, ext: &str, id: &str, value: Option<Value>) -> Result<Option<Settings>, String> {
    let specs = specs(core, ext).await?;
    let spec = specs.iter().find(|spec| spec.id == id).ok_or(t!("The extension has no such setting."))?;
    let refused = || t!("“{title}” can't have this value.", title = spec.title);
    let value = value.map(|value| spec.accept(&value).ok_or_else(refused)).transpose()?;
    // The default isn't kept, so that a new one of an update counts. It is compared as it would be kept.
    let value = value.filter(|value| spec.accept(&spec.default()).as_ref() != Some(value));

    let (id, path) = (id.to_owned(), path(core, ext));
    let lock = storage.file_lock(&path).lock_owned().await;
    blocking(move || {
        let mut kept = load_map(&path)?;
        if kept.get(&id) == value.as_ref() {
            return Ok(None);
        }
        let before = resolve(&specs, &kept);
        match value {
            Some(value) => kept.insert(id, value),
            None => kept.remove(&id),
        };
        save_map(&path, &kept)?;
        // Still the same if what was kept didn't fit any more.
        let values = resolve(&specs, &kept);
        Ok((values != before).then_some(Settings { values, _lock: lock }))
    })
    .await
}

fn path(core: &Core, ext: &str) -> PathBuf {
    core.data_dir().join("extension-storage").join(ext).join("settings.json")
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| t!("Couldn't complete the storage operation: {e}", e))?
}
