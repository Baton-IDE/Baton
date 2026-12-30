//! Files a user picked for an extension (`sqlite.pick`, `socket.pickPem`), kept separately under
//! `<data>/extension-storage/<ext>/` (`databases.json`, `certificates.json`) so that it can use them again later.
//! The extension only knows an id and the file's name, never where it is. `storage.*` has no scope that leads there.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};

/// The one picked longest ago makes room.
const MAX_PICKED: usize = 100;
const MAX_FILE_BYTES: u64 = 1024 * 1024;

const SAVE_ERROR: &str = mark!("Couldn't remember the chosen file.");
const DATABASE_GONE_ERROR: &str = mark!("Baton doesn't know this database file any more. Let the user choose it again.");
const CERTIFICATE_GONE_ERROR: &str = mark!("Baton doesn't know this certificate or key file any more. Let the user choose it again.");

/// Several windows may run the same extension.
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickedKind {
    Database,
    Certificate,
}

impl PickedKind {
    fn file_name(self) -> &'static str {
        match self {
            Self::Database => "databases.json",
            Self::Certificate => "certificates.json",
        }
    }

    fn gone_error(self) -> &'static str {
        match self {
            Self::Database => DATABASE_GONE_ERROR,
            Self::Certificate => CERTIFICATE_GONE_ERROR,
        }
    }
}

pub(crate) struct Picked {
    file: PathBuf,
    kind: PickedKind,
    /// Where the extension came from: another one with the same id gets nothing.
    source: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    source: String,
    files: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    path: PathBuf,
    write: bool,
}

impl Picked {
    /// `ext` must be installed: its id becomes part of the path.
    pub fn new(data_dir: &Path, ext: &str, source: &str, kind: PickedKind) -> Self {
        Self { file: data_dir.join("extension-storage").join(ext).join(kind.file_name()), kind, source: source.to_owned() }
    }

    pub fn databases(data_dir: &Path, ext: &str, source: &str) -> Self {
        Self::new(data_dir, ext, source, PickedKind::Database)
    }

    pub fn certificates(data_dir: &Path, ext: &str, source: &str) -> Self {
        Self::new(data_dir, ext, source, PickedKind::Certificate)
    }

    /// Keeps what the user picked and gives its id and name. One that doesn't exist is made if `create`. Blocks.
    pub fn remember(&self, path: &Path, write: bool, create: bool) -> Result<(String, String), String> {
        let write = write && self.kind == PickedKind::Database;
        let create = create && write;
        if !path.is_absolute() {
            return Err(baton_i18n::text(SAVE_ERROR).into());
        }
        if create && write {
            match fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(t!("Couldn't create the file.").into()),
                _ => {}
            }
        }
        // As it really is, so that nothing can be put in the way of a link later.
        let real = fs::canonicalize(path).map_err(|_| t!("Couldn't find the chosen file."))?;
        if !fs::metadata(&real).is_ok_and(|meta| meta.is_file()) {
            return Err(t!("What was chosen isn't a file.").into());
        }
        // A path that isn't text can't be kept.
        let name = real.file_name().and_then(|name| name.to_str()).filter(|_| real.to_str().is_some());
        let name = name.ok_or(baton_i18n::text(SAVE_ERROR))?.to_owned();

        let _guard = lock();
        let mut kept = self.load();
        let known = kept.files.iter().position(|one| one.path == real).map(|at| kept.files.remove(at));
        let entry = match known {
            Some(one) => Entry { write: one.write || write, ..one },
            None => Entry { id: new_id()?, path: real, write },
        };
        let id = entry.id.clone();
        kept.files.push(entry);
        let extra = kept.files.len().saturating_sub(MAX_PICKED);
        kept.files.drain(..extra);
        let bytes = serde_json::to_vec_pretty(&kept).map_err(|_| baton_i18n::text(SAVE_ERROR))?;
        let folder = self.file.parent().ok_or(baton_i18n::text(SAVE_ERROR))?;
        fs::create_dir_all(folder).map_err(|_| baton_i18n::text(SAVE_ERROR))?;
        baton_core::atomic::write_atomic_bytes(&self.file, &bytes).map_err(|_| baton_i18n::text(SAVE_ERROR))?;
        Ok((id, name))
    }

    /// Where the file `id` is, and its name, if the user allowed what is asked for. Blocks.
    pub fn find(&self, id: &str, write: bool) -> Result<(PathBuf, String), String> {
        let _guard = lock();
        let entry = self.load().files.into_iter().find(|one| one.id == id).ok_or(baton_i18n::text(self.kind.gone_error()))?;
        if write && (!entry.write || self.kind != PickedKind::Database) {
            return Err(t!("The user only allowed reading this file. Use pick with write to ask for more.").into());
        }
        let name = entry.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Ok((entry.path, name))
    }

    /// Nothing if it is broken or of another extension.
    fn load(&self) -> Kept {
        let small = fs::metadata(&self.file).is_ok_and(|meta| meta.len() <= MAX_FILE_BYTES);
        let kept = small.then(|| fs::read(&self.file).ok()).flatten().and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
        let empty = || Kept { source: self.source.clone(), files: Vec::new() };
        kept.filter(|kept| kept.source == self.source).unwrap_or_else(empty)
    }
}

fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn new_id() -> Result<String, String> {
    let mut raw = [0u8; 16];
    SystemRandom::new().fill(&mut raw).map_err(|_| baton_i18n::text(SAVE_ERROR))?;
    Ok(raw.iter().map(|byte| format!("{byte:02x}")).collect())
}
