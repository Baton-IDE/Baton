//! In-app notification centre: one shared [`Notices`] entity across all windows,
//! holding recent toasts, chat events, and update notices with debounced atomic persistence.

use std::{
    fmt,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use baton_core::atomic::write_atomic_bytes;
use gpui::{App, AppContext as _, Context, Entity, Global, Task, Window};
use serde::{Deserialize, Serialize};

use crate::{git_model, history, settings::SettingsTab};

pub const MAX_NOTICES: usize = 200;
pub const MAX_TEXT_CHARS: usize = 2_000;
pub const DEDUPE_WINDOW_MS: u64 = 10_000;
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

const FILE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Target {
    #[default]
    None,
    Chat(String),
    Settings(&'static str),
    Extension(String),
}

pub type NoticeCallback = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct NoticeAction {
    pub label: String,
    pub run: NoticeCallback,
}

impl NoticeAction {
    #[allow(dead_code)]
    pub fn new(label: impl Into<String>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), run: Rc::new(run) }
    }
}

impl fmt::Debug for NoticeAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NoticeAction").field("label", &self.label).finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct Notice {
    pub id: u64,
    /// Unix epoch timestamp in milliseconds.
    pub at: u64,
    pub tone: Tone,
    pub title: Option<String>,
    pub body: String,
    pub target: Target,
    pub key: Option<String>,
    pub action: Option<NoticeAction>,
    pub read: bool,
    /// Number of merged identical notices (1 when unique).
    pub count: u32,
}

impl fmt::Debug for Notice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Notice")
            .field("id", &self.id)
            .field("at", &self.at)
            .field("tone", &self.tone)
            .field("title", &self.title)
            .field("body", &self.body)
            .field("target", &self.target)
            .field("key", &self.key)
            .field("action", &self.action)
            .field("read", &self.read)
            .field("count", &self.count)
            .finish()
    }
}

#[derive(Clone, Default)]
pub struct NewNotice {
    pub tone: Tone,
    pub title: Option<String>,
    pub body: String,
    pub target: Target,
    pub key: Option<String>,
    pub action: Option<NoticeAction>,
}

impl NewNotice {
    pub fn new(tone: Tone, body: impl Into<String>) -> Self {
        Self { tone, body: body.into(), ..Self::default() }
    }

    pub fn info(body: impl Into<String>) -> Self {
        Self::new(Tone::Info, body)
    }

    #[allow(dead_code)]
    pub fn success(body: impl Into<String>) -> Self {
        Self::new(Tone::Success, body)
    }

    #[allow(dead_code)]
    pub fn warning(body: impl Into<String>) -> Self {
        Self::new(Tone::Warning, body)
    }

    #[allow(dead_code)]
    pub fn error(body: impl Into<String>) -> Self {
        Self::new(Tone::Error, body)
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        let title = title.into();
        self.title = (!title.trim().is_empty()).then_some(title);
        self
    }

    pub fn target(mut self, target: Target) -> Self {
        self.target = target;
        self
    }

    pub fn key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.key = (!key.is_empty()).then_some(key);
        self
    }

    #[allow(dead_code)]
    pub fn action(mut self, label: impl Into<String>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.action = Some(NoticeAction::new(label, run));
        self
    }
}

/// Global holding the shared [`Notices`] entity for all windows.
pub struct InstalledNotices(pub Entity<Notices>);

impl Global for InstalledNotices {}

pub struct Notices {
    /// Newest first.
    items: Vec<Notice>,
    next_id: u64,
    /// `None` in tests, demo, or when a newer-format file is on disk.
    path: Option<PathBuf>,
    version: u64,
    written: Arc<Mutex<u64>>,
    save_task: Option<Task<()>>,
}

impl Notices {
    /// Loads existing notices from `path` if present and compatible. Missing, broken, or
    /// newer-format files are ignored and never fail startup.
    pub fn new(path: Option<PathBuf>) -> Self {
        let (items, newer) = match &path {
            Some(path) => load_file(path),
            None => (Vec::new(), false),
        };
        let next_id = items.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        Self {
            items,
            next_id,
            path: if newer { None } else { path },
            version: 0,
            written: Arc::new(Mutex::new(0)),
            save_task: None,
        }
    }

    /// Records a notice at the current system time. Returns its id, or `None` if blank.
    pub fn post(&mut self, notice: NewNotice, cx: &mut Context<Self>) -> Option<u64> {
        self.post_at(notice, now_ms(), cx)
    }

    /// Records a notice with an explicit Unix millisecond timestamp (also used in tests).
    pub fn post_at(&mut self, notice: NewNotice, now: u64, cx: &mut Context<Self>) -> Option<u64> {
        let title = notice.title.map(|t| cut_chars(&t, MAX_TEXT_CHARS)).filter(|t| !t.trim().is_empty());
        let body = cut_chars(&notice.body, MAX_TEXT_CHARS);
        if body.trim().is_empty() && title.is_none() {
            return None;
        }
        let key = notice.key.filter(|k| !k.is_empty());

        if let Some(ref key) = key {
            self.items.retain(|existing| existing.key.as_deref() != Some(key.as_str()));
        } else if let Some(pos) = self.items.iter().position(|existing| {
            existing.key.is_none()
                && now.saturating_sub(existing.at) <= DEDUPE_WINDOW_MS
                && existing.tone == notice.tone
                && existing.title == title
                && existing.body == body
                && existing.target == notice.target
        }) {
            let mut existing = self.items.remove(pos);
            existing.count = existing.count.saturating_add(1);
            existing.at = now;
            existing.read = false;
            if notice.action.is_some() {
                existing.action = notice.action;
            }
            let id = existing.id;
            self.items.insert(0, existing);
            self.changed(cx);
            return Some(id);
        }

        let id = self.next_id;
        self.next_id += 1;
        self.items.insert(
            0,
            Notice {
                id,
                at: now,
                tone: notice.tone,
                title,
                body,
                target: notice.target,
                key,
                action: notice.action,
                read: false,
                count: 1,
            },
        );
        self.items.truncate(MAX_NOTICES);
        self.changed(cx);
        Some(id)
    }

    /// Removes the notice with `key`, if any. Returns `true` if one was removed.
    pub fn withdraw(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.key.as_deref() != Some(key));
        if self.items.len() == before {
            return false;
        }
        self.changed(cx);
        true
    }

    /// Marks every notice read.
    pub fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let mut any = false;
        for item in &mut self.items {
            if !item.read {
                item.read = true;
                any = true;
            }
        }
        if any {
            self.changed(cx);
        }
    }

    /// Marks the notice matching `key` read, if unread.
    pub fn mark_read_by_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            if item.key.as_deref() == Some(key) && !item.read {
                item.read = true;
                changed = true;
            }
        }
        if changed {
            self.changed(cx);
        }
        changed
    }

    /// Removes a single notice by `id`.
    pub fn remove(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let before = self.items.len();
        self.items.retain(|n| n.id != id);
        if self.items.len() == before {
            return false;
        }
        self.changed(cx);
        true
    }

    /// Removes all notices.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        self.items.clear();
        self.changed(cx);
    }

    pub fn unread(&self) -> usize {
        self.items.iter().filter(|n| !n.read).count()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterates notices newest first.
    pub fn iter(&self) -> std::slice::Iter<'_, Notice> {
        self.items.iter()
    }

    /// Flushes any pending save to disk immediately (e.g. before app exit).
    pub fn flush(&mut self) {
        self.save_task.take();
        if let Some(write) = self.prepare_write() {
            write();
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.version += 1;
        cx.notify();
        if self.path.is_none() {
            return;
        }
        let timer = cx.background_executor().timer(SAVE_DEBOUNCE);
        self.save_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            let write = this.update(cx, |this, _| {
                if let Some(task) = this.save_task.take() {
                    task.detach();
                }
                this.prepare_write()
            });
            if let Ok(Some(write)) = write {
                cx.background_executor().spawn(async move { write() }).await;
            }
        }));
    }

    fn prepare_write(&self) -> Option<impl FnOnce() + Send + 'static + use<>> {
        let path = self.path.clone()?;
        let version = self.version;
        let written = self.written.clone();
        if *written.lock().unwrap_or_else(|e| e.into_inner()) >= version {
            return None;
        }
        let file = SavedFile {
            version: FILE_VERSION,
            notices: self.items.iter().map(SavedNotice::from).collect(),
        };
        let bytes = serde_json::to_vec(&file).ok()?;
        Some(move || {
            let mut written = written.lock().unwrap_or_else(|e| e.into_inner());
            if version <= *written {
                return;
            }
            let folder = path.parent().map_or(Ok(()), std::fs::create_dir_all);
            match folder.and_then(|()| write_atomic_bytes(&path, &bytes)) {
                Ok(()) => *written = version,
                Err(error) => eprintln!("Couldn't save notifications: {error}"),
            }
        })
    }
}

/// Installs the global [`Notices`] entity once before windows open.
pub fn install(path: Option<PathBuf>, cx: &mut App) -> Entity<Notices> {
    let entity = cx.new(|_| Notices::new(path));
    cx.set_global(InstalledNotices(entity.clone()));
    entity
}

/// Returns the shared [`Notices`] entity, or `None` when not installed (e.g. in isolated unit tests).
pub fn global(cx: &App) -> Option<Entity<Notices>> {
    cx.try_global::<InstalledNotices>().map(|installed| installed.0.clone())
}

/// Posts a notice to the shared store if installed; no-op otherwise.
pub fn post(notice: NewNotice, cx: &mut App) -> Option<u64> {
    let entity = global(cx)?;
    entity.update(cx, |notices, cx| notices.post(notice, cx))
}

/// Removes the notice with `key` from the shared store if installed.
pub fn withdraw(key: &str, cx: &mut App) {
    if let Some(entity) = global(cx) {
        entity.update(cx, |notices, cx| {
            notices.withdraw(key, cx);
        });
    }
}

/// Marks the notice with `key` read in the shared store if installed.
pub fn mark_read_by_key(key: &str, cx: &mut App) {
    if let Some(entity) = global(cx) {
        entity.update(cx, |notices, cx| {
            notices.mark_read_by_key(key, cx);
        });
    }
}

/// Flushes pending writes to disk synchronously if installed.
pub fn flush(cx: &mut App) {
    if let Some(entity) = global(cx) {
        entity.update(cx, |notices, _| notices.flush());
    }
}

/// Formats a notification timestamp relative to `now_ms`:
/// `"just now"`, `"5 minutes ago"`, `"2 hours ago"`, `"Yesterday"`, `"Dec 24"`, `"Dec 24, 2025"`.
pub fn format_time(at_ms: u64, now_ms: u64) -> String {
    let at_secs = (at_ms / 1000) as i64;
    let now_secs = (now_ms / 1000) as i64;
    let diff = (now_secs - at_secs).max(0);
    if diff < 24 * 3600 {
        return git_model::relative_time(at_secs, now_secs);
    }
    let then = history::local_datetime(at_ms).date;
    let today = history::local_datetime(now_ms).date;
    if history::days_from_civil(today) > history::days_from_civil(then) {
        history::day_heading(then, today)
    } else {
        git_model::relative_time(at_secs, now_secs)
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn cut_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// ---- persistence ----

#[derive(Serialize, Deserialize)]
struct SavedFile {
    version: u32,
    #[serde(default)]
    notices: Vec<SavedNotice>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum SavedTarget {
    None,
    Chat { key: String },
    Settings { tab: String },
    Extension { id: String },
}

impl From<&Target> for SavedTarget {
    fn from(target: &Target) -> Self {
        match target {
            Target::None => Self::None,
            Target::Chat(key) => Self::Chat { key: key.clone() },
            Target::Settings(tab) => Self::Settings { tab: (*tab).to_owned() },
            Target::Extension(id) => Self::Extension { id: id.clone() },
        }
    }
}

impl From<SavedTarget> for Target {
    fn from(saved: SavedTarget) -> Self {
        match saved {
            SavedTarget::None => Self::None,
            SavedTarget::Chat { key } if !key.is_empty() => Self::Chat(key),
            SavedTarget::Settings { tab } => SettingsTab::from_id(&tab).map_or(Self::None, |t| Self::Settings(t.id())),
            SavedTarget::Extension { id } if !id.is_empty() => Self::Extension(id),
            _ => Self::None,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedNotice {
    id: u64,
    at: u64,
    tone: Tone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    body: String,
    #[serde(default)]
    target: Option<SavedTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default)]
    read: bool,
    #[serde(default = "default_count")]
    count: u32,
}

fn default_count() -> u32 {
    1
}

impl From<&Notice> for SavedNotice {
    fn from(notice: &Notice) -> Self {
        Self {
            id: notice.id,
            at: notice.at,
            tone: notice.tone,
            title: notice.title.clone(),
            body: notice.body.clone(),
            target: match notice.target {
                Target::None => None,
                _ => Some(SavedTarget::from(&notice.target)),
            },
            key: notice.key.clone(),
            read: notice.read,
            count: notice.count,
        }
    }
}

/// Returns `(items, is_newer_format)`.
fn load_file(path: &Path) -> (Vec<Notice>, bool) {
    let Ok(bytes) = std::fs::read(path) else {
        return (Vec::new(), false);
    };
    let Ok(saved) = serde_json::from_slice::<SavedFile>(&bytes) else {
        return (Vec::new(), false);
    };
    if saved.version > FILE_VERSION {
        return (Vec::new(), true);
    }
    if saved.version != FILE_VERSION {
        return (Vec::new(), false);
    }
    let mut items: Vec<Notice> = saved
        .notices
        .into_iter()
        .take(MAX_NOTICES)
        .filter_map(|n| {
            let title = n.title.map(|t| cut_chars(&t, MAX_TEXT_CHARS)).filter(|t| !t.trim().is_empty());
            let body = cut_chars(&n.body, MAX_TEXT_CHARS);
            if body.trim().is_empty() && title.is_none() {
                return None;
            }
            Some(Notice {
                id: n.id,
                at: n.at,
                tone: n.tone,
                title,
                body,
                target: n.target.map(Target::from).unwrap_or(Target::None),
                key: n.key.filter(|k| !k.is_empty()),
                action: None,
                read: n.read,
                count: n.count.max(1),
            })
        })
        .collect();
    // Ensure ids are unique even if a hand-edited file repeated one.
    let mut seen = std::collections::HashSet::new();
    let mut next = items.iter().map(|n| n.id).max().unwrap_or(0) + 1;
    for item in &mut items {
        if item.id == 0 || !seen.insert(item.id) {
            item.id = next;
            next += 1;
        }
    }
    (items, false)
}

#[cfg(test)]
#[path = "notices_tests.rs"]
mod tests;
