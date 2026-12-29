//! Passwords of extensions: encrypted in `<data>/extension-storage/<ext>/secrets.json` with a key from the key store of
//! the system.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use baton_core::Core;
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ext::find_installed;
use crate::ext_ask::{Answer, Ask, Asker, Key, Secret};

const FILE_VERSION: u32 = 1;
const AAD_TAG: &str = "baton-secret-1";
const MAX_EXT_LEN: usize = 64;
const MAX_NAME_LEN: usize = 100;
const MAX_TITLE_CHARS: usize = 200;
const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_ITEMS: usize = 100;

const KEY_STORE_ERROR: &str = mark!("Passwords can't be saved because the system's key store isn't available.");
const OPEN_ERROR: &str = mark!("Couldn't open the saved password. Enter it again.");

/// Whose passwords: another extension with the same id (from another registry or folder) gets none of them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Owner {
    pub ext: String,
    pub source: String,
}

/// The permission that `method` needs; `None` when it isn't one of [`Secrets::handle`].
pub(crate) fn permission_of(method: &str) -> Option<&'static str> {
    Some(match method {
        "secrets.ask" | "secrets.set" | "secrets.has" | "secrets.delete" | "secrets.keys" => "secrets",
        "secrets.get" => "secrets.read",
        _ => return None,
    })
}

#[derive(Serialize, Deserialize)]
struct SecretFile {
    version: u32,
    source: String,
    items: BTreeMap<String, StoredItem>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredItem {
    origin: Option<String>,
    nonce: String,
    data: String,
}

struct Loaded {
    file: SecretFile,
    broken: bool,
}

impl SecretFile {
    fn empty(source: &str) -> Self {
        Self { version: FILE_VERSION, source: source.to_owned(), items: BTreeMap::new() }
    }
}

pub(crate) struct Secrets {
    data_dir: PathBuf,
    key: tokio::sync::Mutex<Option<Key>>,
    file_lock: Arc<tokio::sync::Mutex<()>>,
    /// To save only for what is installed. `None` in tests.
    installed: Option<Core>,
}

impl Secrets {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            key: tokio::sync::Mutex::new(None),
            file_lock: Arc::new(tokio::sync::Mutex::new(())),
            installed: None,
        }
    }

    /// Saves nothing for an extension that was uninstalled, or replaced from elsewhere, while it still runs.
    pub fn of_installed(core: Core) -> Self {
        Self { installed: Some(core.clone()), ..Self::new(core.data_dir().to_path_buf()) }
    }

    /// No password is saved while this is held.
    pub async fn lock_files(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.file_lock.clone().lock_owned().await
    }

    /// Answers a request; the permission is checked already.
    pub async fn handle(&self, owner: &Owner, asker: &Asker, method: &str, params: &Value) -> Result<Value, String> {
        let path = self.file_path(owner)?;
        if !params.is_object() {
            return Err(t!("The request isn't valid.").into());
        }
        match method {
            "secrets.ask" => self.handle_ask(owner, asker, path, params).await,
            "secrets.set" => self.handle_set(owner, asker, path, params).await,
            "secrets.has" => self.handle_has(owner, path, params).await,
            "secrets.delete" => self.handle_delete(owner, path, params).await,
            "secrets.keys" => self.handle_keys(owner, path).await,
            "secrets.get" => self.handle_get(owner, asker, path, params).await,
            _ => Err(t!("This request isn't allowed: {method}", method)),
        }
    }

    /// The password `name` for a request to `origin`. An error, without the value, if there is none or it isn't for there.
    pub async fn for_origin(&self, owner: &Owner, asker: &Asker, name: &str, origin: &str) -> Result<Secret, String> {
        let path = self.file_path(owner)?;
        let source = owner.source.clone();
        let key_name = name.to_owned();
        let item = self
            .with_file(move || {
                let mut loaded = load_file(&path, &source)?;
                Ok(loaded.file.items.remove(&key_name))
            })
            .await?;
        let Some(item) = item else {
            return Err(t!("No saved password: {name}", name));
        };
        if item.origin.as_deref() != Some(origin) {
            return Err(t!("The password “{name}” can't be sent to this address.", name));
        }
        let key = self.get_key(asker).await?;
        let plain = decrypt(&owner.ext, &owner.source, name, &item, &key)?;
        Ok(Secret(plain))
    }

    async fn handle_ask(&self, owner: &Owner, asker: &Asker, path: PathBuf, params: &Value) -> Result<Value, String> {
        let name = require_name(params)?;
        let title = parse_title(params, name)?;
        let origin = optional_origin(params)?;
        // Fetch the key first so the user does not type a password that cannot be stored.
        let key = self.get_key(asker).await?;
        let answer = asker.ask(Ask::Secret { name: name.to_owned(), title, origin: origin.clone() }).await;
        let Answer::Secret(secret) = answer else {
            return Ok(Value::Bool(false));
        };
        if secret.0.is_empty() {
            return Ok(Value::Bool(false));
        }
        check_value_len(&secret.0)?;
        let item = encrypt(&owner.ext, &owner.source, name, origin, &secret.0, &key)?;
        self.save_item(path, owner, name.to_owned(), item).await?;
        Ok(Value::Bool(true))
    }

    async fn handle_set(&self, owner: &Owner, asker: &Asker, path: PathBuf, params: &Value) -> Result<Value, String> {
        let name = require_name(params)?;
        let value = require_value(params)?;
        let origin = optional_origin(params)?;
        let key = self.get_key(asker).await?;
        let item = encrypt(&owner.ext, &owner.source, name, origin, value, &key)?;
        self.save_item(path, owner, name.to_owned(), item).await?;
        Ok(Value::Null)
    }

    async fn handle_has(&self, owner: &Owner, path: PathBuf, params: &Value) -> Result<Value, String> {
        let name = require_name(params)?.to_owned();
        let source = owner.source.clone();
        let exists = self
            .with_file(move || {
                let loaded = load_file(&path, &source)?;
                Ok(loaded.file.items.contains_key(&name))
            })
            .await?;
        Ok(Value::Bool(exists))
    }

    async fn handle_delete(&self, owner: &Owner, path: PathBuf, params: &Value) -> Result<Value, String> {
        let name = require_name(params)?.to_owned();
        let source = owner.source.clone();
        self.with_file(move || {
            let mut loaded = load_file(&path, &source)?;
            if loaded.file.items.remove(&name).is_some() {
                save_file(&path, &loaded.file, loaded.broken)?;
            }
            Ok(())
        })
        .await?;
        Ok(Value::Null)
    }

    async fn handle_keys(&self, owner: &Owner, path: PathBuf) -> Result<Value, String> {
        let source = owner.source.clone();
        let keys = self
            .with_file(move || {
                let loaded = load_file(&path, &source)?;
                Ok(loaded.file.items.into_keys().map(Value::String).collect())
            })
            .await?;
        Ok(Value::Array(keys))
    }

    async fn handle_get(&self, owner: &Owner, asker: &Asker, path: PathBuf, params: &Value) -> Result<Value, String> {
        let name = require_name(params)?;
        let key_name = name.to_owned();
        let source = owner.source.clone();
        let item = self
            .with_file(move || {
                let mut loaded = load_file(&path, &source)?;
                Ok(loaded.file.items.remove(&key_name))
            })
            .await?;
        let Some(item) = item else {
            return Ok(Value::Null);
        };
        let key = self.get_key(asker).await?;
        let plain = decrypt(&owner.ext, &owner.source, name, &item, &key)?;
        Ok(Value::String(plain))
    }

    async fn save_item(&self, path: PathBuf, owner: &Owner, name: String, item: StoredItem) -> Result<(), String> {
        let guard = self.lock_files().await;
        if let Some(core) = &self.installed
            && !find_installed(core, &owner.ext).await.is_ok_and(|entry| entry.source == owner.source)
        {
            return Err(t!("Couldn't find the installed extension.").into());
        }
        let source = owner.source.clone();
        Self::locked(guard, move || {
            let mut loaded = load_file(&path, &source)?;
            if !loaded.file.items.contains_key(&name) && loaded.file.items.len() >= MAX_ITEMS {
                return Err(t!("Up to {max} passwords can be saved.", max = MAX_ITEMS));
            }
            loaded.file.items.insert(name, item);
            save_file(&path, &loaded.file, loaded.broken)
        })
        .await
    }

    fn file_path(&self, owner: &Owner) -> Result<PathBuf, String> {
        if !valid_ext(&owner.ext) {
            return Err(t!("The extension id isn't valid.").into());
        }
        Ok(self.data_dir.join("extension-storage").join(&owner.ext).join("secrets.json"))
    }

    /// Loads or requests the shared encryption key; concurrent callers share one prompt.
    async fn get_key(&self, asker: &Asker) -> Result<Key, String> {
        let mut guard = self.key.lock().await;
        if let Some(key) = guard.as_ref() {
            return Ok(key.clone());
        }
        let mut raw = [0u8; 32];
        SystemRandom::new()
            .fill(&mut raw)
            .map_err(|_| t!("Couldn't create the encryption key.").to_owned())?;
        match asker.ask(Ask::Key { new: Key(raw) }).await {
            Answer::Key(key) => {
                *guard = Some(key.clone());
                Ok(key)
            }
            _ => Err(baton_i18n::text(KEY_STORE_ERROR).into()),
        }
    }

    async fn with_file<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        Self::locked(self.lock_files().await, f).await
    }

    async fn locked<T, F>(guard: tokio::sync::OwnedMutexGuard<()>, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            f()
        })
        .await
        .map_err(|e| t!("Couldn't complete the password operation: {e}", e))?
    }
}

fn valid_ext(ext: &str) -> bool {
    !ext.is_empty()
        && ext.len() <= MAX_EXT_LEN
        && ext.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_exact_origin(origin: &str) -> bool {
    origin != baton_ext::origin::ASK && !origin.contains('*') && baton_ext::origin::is_pattern(origin)
}

fn require_name(params: &Value) -> Result<&str, String> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| t!("The password name isn't valid.").to_owned())?;
    if !valid_name(name) {
        return Err(t!("The password name isn't valid.").into());
    }
    Ok(name)
}

fn require_value(params: &Value) -> Result<&str, String> {
    let value = params
        .get("value")
        .and_then(Value::as_str)
        .ok_or_else(|| t!("The password value isn't valid.").to_owned())?;
    if value.is_empty() {
        return Err(t!("The password is empty.").into());
    }
    check_value_len(value)?;
    Ok(value)
}

fn check_value_len(value: &str) -> Result<(), String> {
    if value.len() > MAX_VALUE_BYTES {
        return Err(t!("The password is too long (64 KB at most).").into());
    }
    Ok(())
}

fn optional_origin(params: &Value) -> Result<Option<String>, String> {
    match params.get("origin") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(origin)) if is_exact_origin(origin) => Ok(Some(origin.clone())),
        Some(_) => Err(t!("The address isn't valid.").into()),
    }
}

fn parse_title(params: &Value, name: &str) -> Result<String, String> {
    match params.get("title") {
        None | Some(Value::Null) => Ok(name.to_owned()),
        Some(Value::String(title)) => {
            let trimmed = title.trim();
            if trimmed.is_empty() {
                Ok(name.to_owned())
            } else {
                Ok(trimmed.chars().take(MAX_TITLE_CHARS).collect())
            }
        }
        Some(_) => Err(t!("The title isn't valid.").into()),
    }
}

fn aad_text(ext: &str, source: &str, name: &str, origin: Option<&str>) -> String {
    serde_json::to_string(&(AAD_TAG, ext, source, name, origin))
        .expect("serializing secret AAD tuple is infallible")
}

fn encrypt(
    ext: &str,
    source: &str,
    name: &str,
    origin: Option<String>,
    plaintext: &str,
    key: &Key,
) -> Result<StoredItem, String> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &key.0)
        .map_err(|_| t!("The encryption key isn't valid.").to_owned())?;
    let cipher = LessSafeKey::new(unbound);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| t!("Couldn't generate random numbers.").to_owned())?;
    let aad = aad_text(ext, source, name, origin.as_deref());
    let mut data = plaintext.as_bytes().to_vec();
    cipher
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(aad.as_bytes()), &mut data)
        .map_err(|_| t!("Couldn't encrypt the password.").to_owned())?;
    Ok(StoredItem { origin, nonce: STANDARD.encode(nonce_bytes), data: STANDARD.encode(data) })
}

fn decrypt(ext: &str, source: &str, name: &str, item: &StoredItem, key: &Key) -> Result<String, String> {
    let unbound = UnboundKey::new(&CHACHA20_POLY1305, &key.0).map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())?;
    let cipher = LessSafeKey::new(unbound);
    let nonce_vec = STANDARD.decode(&item.nonce).map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())?;
    let nonce_bytes: [u8; NONCE_LEN] = nonce_vec.try_into().map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())?;
    let mut data = STANDARD.decode(&item.data).map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())?;
    let aad = aad_text(ext, source, name, item.origin.as_deref());
    let plain = cipher
        .open_in_place(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(aad.as_bytes()), &mut data)
        .map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())?;
    String::from_utf8(plain.to_vec()).map_err(|_| baton_i18n::text(OPEN_ERROR).to_owned())
}

fn load_file(path: &Path, expected_source: &str) -> Result<Loaded, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(Loaded { file: SecretFile::empty(expected_source), broken: false });
        }
        Err(e) => return Err(t!("Couldn't read the password file: {e}", e)),
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(Loaded { file: SecretFile::empty(expected_source), broken: true });
    };
    let Some(obj) = raw.as_object() else {
        return Ok(Loaded { file: SecretFile::empty(expected_source), broken: true });
    };
    match obj.get("version").and_then(Value::as_u64) {
        Some(v) if v > u64::from(FILE_VERSION) => {
            return Err(t!("The password file was made by a newer version and can't be read.").into());
        }
        Some(1) => {}
        _ => return Ok(Loaded { file: SecretFile::empty(expected_source), broken: true }),
    }
    let Ok(file) = serde_json::from_value::<SecretFile>(raw) else {
        return Ok(Loaded { file: SecretFile::empty(expected_source), broken: true });
    };
    if file.source != expected_source {
        return Ok(Loaded { file: SecretFile::empty(expected_source), broken: false });
    }
    Ok(Loaded { file, broken: false })
}

fn save_file(path: &Path, file: &SecretFile, broken: bool) -> Result<(), String> {
    if broken {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".broken");
        let _ = std::fs::remove_file(&backup);
        let _ = std::fs::rename(path, &backup);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| t!("Couldn't create the password folder: {e}", e))?;
    }
    let bytes = serde_json::to_vec_pretty(file).map_err(|e| t!("Couldn't clean up the passwords: {e}", e))?;
    baton_core::atomic::write_atomic_bytes(path, &bytes)
        .map_err(|e| t!("Couldn't save the password file: {e}", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| t!("Couldn't set the permissions of the password file: {e}", e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;
    use crate::ext::HostMsg;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("baton-ext-secrets-{tag}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> PathBuf {
            self.0.clone()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn owner(ext: &str, source: &str) -> Owner {
        Owner { ext: ext.into(), source: source.into() }
    }

    fn key_asker(key: [u8; 32]) -> Asker {
        Asker::fake(move |ask| match ask {
            Ask::Key { .. } => Answer::Key(Key(key)),
            _ => Answer::Deny,
        })
    }

    fn secret_file_path(dir: &TempDir, ext: &str) -> PathBuf {
        dir.path().join("extension-storage").join(ext).join("secrets.json")
    }

    #[tokio::test]
    async fn round_trip_restart_and_no_plaintext() {
        let dir = TempDir::new("roundtrip");
        let own = owner("my-ext", "registry");
        let asker = key_asker([7u8; 32]);
        let secrets = Secrets::new(dir.path());

        let res = secrets
            .handle(
                &own,
                &asker,
                "secrets.set",
                &json!({ "name": "api_key", "value": "super-secret-value", "origin": "https://api.github.com" }),
            )
            .await
            .unwrap();
        assert_eq!(res, Value::Null);

        let file_path = secret_file_path(&dir, "my-ext");
        let raw = std::fs::read_to_string(&file_path).unwrap();
        assert!(!raw.contains("super-secret-value"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Restart with a fresh Secrets instance and the same key.
        let restarted = Secrets::new(dir.path());
        assert_eq!(
            restarted.handle(&own, &asker, "secrets.get", &json!({ "name": "api_key" })).await.unwrap(),
            json!("super-secret-value")
        );
        assert_eq!(
            restarted.for_origin(&own, &asker, "api_key", "https://api.github.com").await.unwrap(),
            Secret("super-secret-value".into())
        );

        // Restart with a different key fails to open.
        let wrong_key = key_asker([9u8; 32]);
        let other_restart = Secrets::new(dir.path());
        assert_eq!(
            other_restart.handle(&own, &wrong_key, "secrets.get", &json!({ "name": "api_key" })).await.unwrap_err(),
            OPEN_ERROR
        );
        assert_eq!(
            other_restart.for_origin(&own, &wrong_key, "api_key", "https://api.github.com").await.unwrap_err(),
            OPEN_ERROR
        );
    }

    #[tokio::test]
    async fn for_origin_checks_missing_and_origin_without_leaking_value() {
        let dir = TempDir::new("origin");
        let own = owner("demo", "registry");
        let asker = key_asker([1u8; 32]);
        let secrets = Secrets::new(dir.path());

        secrets
            .handle(&own, &asker, "secrets.set", &json!({ "name": "scoped", "value": "tok-1", "origin": "https://api.example.com" }))
            .await
            .unwrap();
        secrets
            .handle(&own, &asker, "secrets.set", &json!({ "name": "unscoped", "value": "tok-2", "origin": null }))
            .await
            .unwrap();

        let err_missing = secrets.for_origin(&own, &asker, "absent", "https://api.example.com").await.unwrap_err();
        assert_eq!(err_missing, "No saved password: absent");

        let err_wrong = secrets.for_origin(&own, &asker, "scoped", "https://evil.example.com").await.unwrap_err();
        assert_eq!(err_wrong, "The password “scoped” can't be sent to this address.");
        assert!(!err_wrong.contains("tok-1"));

        let err_none = secrets.for_origin(&own, &asker, "unscoped", "https://api.example.com").await.unwrap_err();
        assert_eq!(err_none, "The password “unscoped” can't be sent to this address.");
        assert!(!err_none.contains("tok-2"));
    }

    #[tokio::test]
    async fn other_source_sees_nothing_and_replaces_on_save() {
        let dir = TempDir::new("source");
        let first = owner("demo", "registry");
        let second = owner("demo", "dev:/tmp/demo");
        let asker = key_asker([2u8; 32]);
        let secrets = Secrets::new(dir.path());

        secrets
            .handle(&first, &asker, "secrets.set", &json!({ "name": "a", "value": "v1", "origin": null }))
            .await
            .unwrap();

        assert_eq!(secrets.handle(&second, &asker, "secrets.has", &json!({ "name": "a" })).await.unwrap(), json!(false));
        assert_eq!(secrets.handle(&second, &asker, "secrets.keys", &json!({})).await.unwrap(), json!([]));
        assert_eq!(secrets.handle(&second, &asker, "secrets.get", &json!({ "name": "a" })).await.unwrap(), Value::Null);

        secrets
            .handle(&second, &asker, "secrets.set", &json!({ "name": "b", "value": "v2", "origin": null }))
            .await
            .unwrap();

        assert_eq!(secrets.handle(&second, &asker, "secrets.keys", &json!({})).await.unwrap(), json!(["b"]));
        assert_eq!(secrets.handle(&first, &asker, "secrets.keys", &json!({})).await.unwrap(), json!([]));
    }

    #[tokio::test]
    async fn tampered_name_or_origin_fails_aad() {
        let dir = TempDir::new("aad");
        let own = owner("demo", "registry");
        let asker = key_asker([3u8; 32]);
        let secrets = Secrets::new(dir.path());

        secrets
            .handle(
                &own,
                &asker,
                "secrets.set",
                &json!({ "name": "token", "value": "secret", "origin": "https://a.example.com" }),
            )
            .await
            .unwrap();

        // Move ciphertext to another item name.
        let path = secret_file_path(&dir, "demo");
        let mut parsed: SecretFile = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let moved = parsed.items.remove("token").unwrap();
        parsed.items.insert("other".into(), moved);
        std::fs::write(&path, serde_json::to_vec(&parsed).unwrap()).unwrap();

        assert_eq!(
            secrets.handle(&own, &asker, "secrets.get", &json!({ "name": "other" })).await.unwrap_err(),
            OPEN_ERROR
        );

        // Restore name, but change stored origin.
        let mut item = parsed.items.remove("other").unwrap();
        item.origin = Some("https://evil.example.com".into());
        parsed.items.insert("token".into(), item);
        std::fs::write(&path, serde_json::to_vec(&parsed).unwrap()).unwrap();

        assert_eq!(
            secrets.for_origin(&own, &asker, "token", "https://evil.example.com").await.unwrap_err(),
            OPEN_ERROR
        );
        assert_eq!(
            secrets.handle(&own, &asker, "secrets.get", &json!({ "name": "token" })).await.unwrap_err(),
            OPEN_ERROR
        );
    }

    #[tokio::test]
    async fn key_denied_not_remembered_and_ask_does_not_prompt_secret() {
        let dir = TempDir::new("key-denied");
        let own = owner("demo", "registry");
        let secrets = Secrets::new(dir.path());
        let secret_prompts = Arc::new(AtomicUsize::new(0));
        let key_prompts = Arc::new(AtomicUsize::new(0));

        let sp = secret_prompts.clone();
        let kp = key_prompts.clone();
        let deny_asker = Asker::fake(move |ask| match ask {
            Ask::Key { .. } => {
                kp.fetch_add(1, Ordering::SeqCst);
                Answer::Deny
            }
            Ask::Secret { .. } => {
                sp.fetch_add(1, Ordering::SeqCst);
                Answer::Secret(Secret("should-not-happen".into()))
            }
            _ => Answer::Deny,
        });

        let err = secrets
            .handle(&own, &deny_asker, "secrets.ask", &json!({ "name": "tok", "title": null, "origin": null }))
            .await
            .unwrap_err();
        assert_eq!(err, KEY_STORE_ERROR);
        assert_eq!(secret_prompts.load(Ordering::SeqCst), 0);
        assert_eq!(key_prompts.load(Ordering::SeqCst), 1);

        // Denial is not cached: a working asker succeeds next time.
        let ok_asker = key_asker([4u8; 32]);
        secrets
            .handle(&own, &ok_asker, "secrets.set", &json!({ "name": "tok", "value": "ok", "origin": null }))
            .await
            .unwrap();
        assert_eq!(
            secrets.handle(&own, &ok_asker, "secrets.get", &json!({ "name": "tok" })).await.unwrap(),
            json!("ok")
        );
    }

    #[tokio::test]
    async fn has_keys_and_delete_do_not_need_key() {
        let dir = TempDir::new("no-key");
        let own = owner("demo", "registry");
        let writer = Secrets::new(dir.path());
        let ok_asker = key_asker([5u8; 32]);

        writer
            .handle(&own, &ok_asker, "secrets.set", &json!({ "name": "zeta", "value": "1", "origin": null }))
            .await
            .unwrap();
        writer
            .handle(&own, &ok_asker, "secrets.set", &json!({ "name": "alpha", "value": "2", "origin": null }))
            .await
            .unwrap();

        let fresh = Secrets::new(dir.path());
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let no_ask = Asker::fake(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
            Answer::Deny
        });

        assert_eq!(fresh.handle(&own, &no_ask, "secrets.has", &json!({ "name": "alpha" })).await.unwrap(), json!(true));
        assert_eq!(
            fresh.handle(&own, &no_ask, "secrets.keys", &json!({})).await.unwrap(),
            json!(["alpha", "zeta"])
        );
        assert_eq!(fresh.handle(&own, &no_ask, "secrets.delete", &json!({ "name": "alpha" })).await.unwrap(), Value::Null);
        assert_eq!(fresh.handle(&own, &no_ask, "secrets.keys", &json!({})).await.unwrap(), json!(["zeta"]));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn ask_save_cancel_empty_and_title_truncation() {
        let dir = TempDir::new("ask");
        let own = owner("demo", "registry");
        let secrets = Secrets::new(dir.path());

        let seen_titles = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let titles_ref = seen_titles.clone();
        let asker = Asker::fake(move |ask| match ask {
            Ask::Key { .. } => Answer::Key(Key([6u8; 32])),
            Ask::Secret { name, title, .. } => {
                titles_ref.lock().unwrap().push(title);
                match name.as_str() {
                    "saved" => Answer::Secret(Secret("pw".into())),
                    "empty" => Answer::Secret(Secret(String::new())),
                    _ => Answer::Deny,
                }
            }
            _ => Answer::Deny,
        });

        let long_title = "가".repeat(250);
        assert_eq!(
            secrets
                .handle(&own, &asker, "secrets.ask", &json!({ "name": "saved", "title": long_title, "origin": null }))
                .await
                .unwrap(),
            json!(true)
        );
        assert_eq!(
            secrets
                .handle(&own, &asker, "secrets.ask", &json!({ "name": "cancelled", "title": null, "origin": null }))
                .await
                .unwrap(),
            json!(false)
        );
        assert_eq!(
            secrets
                .handle(&own, &asker, "secrets.ask", &json!({ "name": "empty", "title": "", "origin": null }))
                .await
                .unwrap(),
            json!(false)
        );

        let titles = seen_titles.lock().unwrap().clone();
        assert_eq!(titles[0].chars().count(), 200);
        assert_eq!(titles[1], "cancelled");
        assert_eq!(titles[2], "empty");
        assert_eq!(secrets.handle(&own, &asker, "secrets.keys", &json!({})).await.unwrap(), json!(["saved"]));
    }

    #[tokio::test]
    async fn broken_and_newer_version_files() {
        let dir = TempDir::new("broken-newer");
        let own = owner("demo", "registry");
        let asker = key_asker([8u8; 32]);
        let secrets = Secrets::new(dir.path());
        let path = secret_file_path(&dir, "demo");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // Broken file counts as empty and is renamed to .broken before the next save.
        std::fs::write(&path, b"{not valid json").unwrap();
        assert_eq!(secrets.handle(&own, &asker, "secrets.keys", &json!({})).await.unwrap(), json!([]));
        assert_eq!(secrets.handle(&own, &asker, "secrets.has", &json!({ "name": "x" })).await.unwrap(), json!(false));

        secrets
            .handle(&own, &asker, "secrets.set", &json!({ "name": "x", "value": "val", "origin": null }))
            .await
            .unwrap();
        let broken_path = path.with_file_name("secrets.json.broken");
        assert_eq!(std::fs::read(&broken_path).unwrap(), b"{not valid json");
        assert_eq!(secrets.handle(&own, &asker, "secrets.get", &json!({ "name": "x" })).await.unwrap(), json!("val"));

        // Newer version errors on read and save, and is never overwritten.
        let newer = br#"{"version": 2, "source": "registry", "future": true}"#;
        std::fs::write(&path, newer).unwrap();
        assert!(secrets.handle(&own, &asker, "secrets.keys", &json!({})).await.is_err());
        assert!(
            secrets
                .handle(&own, &asker, "secrets.set", &json!({ "name": "y", "value": "val", "origin": null }))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), newer);
    }

    #[tokio::test]
    async fn validates_names_origins_ext_and_limits() {
        let dir = TempDir::new("validate");
        let own = owner("demo", "registry");
        let asker = key_asker([10u8; 32]);
        let secrets = Secrets::new(dir.path());

        for bad_ext in ["", "Upper", "../escape", "a_b", &"a".repeat(65)] {
            let bad_owner = owner(bad_ext, "registry");
            assert!(secrets.handle(&bad_owner, &asker, "secrets.keys", &json!({})).await.is_err(), "{bad_ext}");
        }

        for bad_name in ["", "has space", "a/b", "한글", &"a".repeat(101)] {
            assert!(
                secrets
                    .handle(&own, &asker, "secrets.set", &json!({ "name": bad_name, "value": "v", "origin": null }))
                    .await
                    .is_err(),
                "{bad_name}"
            );
        }

        for bad_origin in [
            "",
            "ask",
            "https://*.example.com",
            "http://localhost:*",
            "https://api.github.com/",
            "https://API.github.com",
            "https://api.github.com:443",
            "ftp://example.com",
        ] {
            assert!(
                secrets
                    .handle(&own, &asker, "secrets.set", &json!({ "name": "ok", "value": "v", "origin": bad_origin }))
                    .await
                    .is_err(),
                "{bad_origin}"
            );
        }

        // Empty and >64 KB values are rejected.
        assert!(
            secrets
                .handle(&own, &asker, "secrets.set", &json!({ "name": "ok", "value": "", "origin": null }))
                .await
                .is_err()
        );
        assert!(
            secrets
                .handle(&own, &asker, "secrets.set", &json!({ "name": "ok", "value": "x".repeat(MAX_VALUE_BYTES + 1), "origin": null }))
                .await
                .is_err()
        );

        // Max 100 items, overwriting existing is allowed, 101st fails.
        for i in 0..MAX_ITEMS {
            secrets
                .handle(&own, &asker, "secrets.set", &json!({ "name": format!("k{i}"), "value": "v", "origin": null }))
                .await
                .unwrap();
        }
        secrets
            .handle(&own, &asker, "secrets.set", &json!({ "name": "k0", "value": "updated", "origin": null }))
            .await
            .unwrap();
        assert!(
            secrets
                .handle(&own, &asker, "secrets.set", &json!({ "name": "k100", "value": "v", "origin": null }))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn parallel_requests_ask_for_key_only_once() {
        let dir = TempDir::new("parallel-key");
        let own = owner("demo", "registry");
        let secrets = Arc::new(Secrets::new(dir.path()));

        let key_asks = Arc::new(AtomicUsize::new(0));
        let asks_ref = key_asks.clone();
        let (host_tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(HostMsg::Ask(question)) = rx.recv().await {
                if let Ask::Key { new } = question.ask {
                    asks_ref.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    let _ = question.reply.send(Answer::Key(new));
                } else {
                    let _ = question.reply.send(Answer::Deny);
                }
            }
        });
        let asker = Asker { ext: "demo".into(), run_id: 1, host_tx };

        let p1 = json!({ "name": "a", "value": "1", "origin": null });
        let p2 = json!({ "name": "b", "value": "2", "origin": null });
        let p3 = json!({ "name": "c", "value": "3", "origin": null });
        let (r1, r2, r3) = tokio::join!(
            secrets.handle(&own, &asker, "secrets.set", &p1),
            secrets.handle(&own, &asker, "secrets.set", &p2),
            secrets.handle(&own, &asker, "secrets.set", &p3),
        );
        r1.unwrap();
        r2.unwrap();
        r3.unwrap();
        assert_eq!(key_asks.load(Ordering::SeqCst), 1);
        assert_eq!(
            secrets.handle(&own, &asker, "secrets.keys", &json!({})).await.unwrap(),
            json!(["a", "b", "c"])
        );
    }
}
