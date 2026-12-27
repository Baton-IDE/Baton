//! The key that the passwords of all extensions are encrypted with, in the key store of the system: the keychain of
//! macOS, the Credential Manager of Windows, the Secret Service of Linux. The backend encrypts; only the window can
//! reach the key store.

use baton_bridge::Key;
use gpui::{App, AsyncApp};

use crate::store_api::Reply;

/// The entry of the key store, the same for both editions: they share the data folder.
#[cfg(not(any(test, feature = "snapshot")))]
const NAME: &str = "baton-extension-secrets";
#[cfg(not(any(test, feature = "snapshot")))]
const USER: &str = "baton";

/// What is needed of a key store; faked in tests.
pub trait KeyStore {
    /// What is saved, whatever it is; `None` only if there surely is nothing.
    fn read(&self, cx: &App) -> Reply<Result<Option<Vec<u8>>, String>>;
    /// Saves the key; `false` if there is one meanwhile, which stays.
    fn write(&self, key: &Key, cx: &App) -> Reply<Result<bool, String>>;
}

/// The saved key, or `new` once it is saved. Anything unusual is an error and changes nothing: with another key the
/// passwords there are would be lost.
pub async fn read_or_save(keys: &dyn KeyStore, new: Key, cx: &AsyncApp) -> Result<Key, String> {
    let read = || cx.update(|cx| keys.read(cx));
    if let Some(found) = read().await? {
        return key_of(&found);
    }
    let write = cx.update(|cx| keys.write(&new, cx));
    if write.await? {
        return Ok(new);
    }
    // Another Baton was faster.
    let found = read().await?.ok_or(t!("Couldn't read the saved key back."))?;
    key_of(&found)
}

fn key_of(found: &[u8]) -> Result<Key, String> {
    found.try_into().map(Key).map_err(|_| t!("The saved key has the wrong length.").to_owned())
}

/// The key store of the system. Tests and builds that are driven by a script never touch it.
#[cfg(not(any(test, feature = "snapshot")))]
pub fn system() -> impl KeyStore {
    SystemKeys
}

#[cfg(any(test, feature = "snapshot"))]
pub fn system() -> impl KeyStore {
    MemoryKeys::default()
}

#[cfg(not(any(test, feature = "snapshot")))]
struct SystemKeys;

#[cfg(not(any(test, feature = "snapshot")))]
impl KeyStore for SystemKeys {
    fn read(&self, cx: &App) -> Reply<Result<Option<Vec<u8>>, String>> {
        let read = cx.read_credentials(NAME);
        Box::pin(async move { read.await.map(|found| found.map(|(_, key)| key)).map_err(|error| format!("{error:#}")) })
    }

    #[cfg(target_os = "macos")]
    fn write(&self, key: &Key, cx: &App) -> Reply<Result<bool, String>> {
        let write = cx.write_credentials_if_not_exists(NAME, USER, &key.0);
        Box::pin(async move { write.await.map_err(|error| format!("{error:#}")) })
    }

    /// Only called when there was nothing: the others can't check that themselves.
    #[cfg(not(target_os = "macos"))]
    fn write(&self, key: &Key, cx: &App) -> Reply<Result<bool, String>> {
        let write = cx.write_credentials(NAME, USER, &key.0);
        Box::pin(async move { write.await.map(|()| true).map_err(|error| format!("{error:#}")) })
    }
}

/// Forgotten with the window.
#[cfg(any(test, feature = "snapshot"))]
#[derive(Default)]
struct MemoryKeys(std::cell::RefCell<Option<Vec<u8>>>);

#[cfg(any(test, feature = "snapshot"))]
impl KeyStore for MemoryKeys {
    fn read(&self, _: &App) -> Reply<Result<Option<Vec<u8>>, String>> {
        let found = self.0.borrow().clone();
        Box::pin(async move { Ok(found) })
    }

    fn write(&self, key: &Key, _: &App) -> Reply<Result<bool, String>> {
        *self.0.borrow_mut() = Some(key.0.to_vec());
        Box::pin(async { Ok(true) })
    }
}
