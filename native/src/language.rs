//! The language of the app's texts. They are English in the code; another language is an extension with
//! `contributes.translations` (`baton_i18n::Pack`), and the choice is the setting `language`:
//!
//! - absent: never chosen, so it is English and `language_offer.rs` may offer the system's language,
//! - `en`: English,
//! - `<extension id>/<language>`: that pack; English while it is off, gone or broken.
//!
//! A choice applies at the next start ([`install`]), since texts are kept once they were made.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use baton_bridge::{Backend, Dirs};
use baton_core::extensions::{InstalledExtension, translation_file};
use baton_i18n::{BASE, Pack};
use gpui::{App, Entity, SharedString, Window};
use gpui_component::WindowExt as _;
use serde_json::{Value, json};

use crate::{prefs::Prefs, shell_frame::Frame, themes, update};

pub const PREF: &str = "language";

/// The pack this run shows its texts with.
struct Running {
    key: String,
    file: PathBuf,
}

static RUNNING: OnceLock<Running> = OnceLock::new();

/// Shows the texts in the chosen language. Call it before anything else makes a text; whatever is wrong with the
/// choice, the app starts in English.
pub fn install() {
    let chosen = match Backend::default_dirs() {
        Ok(dirs) => chosen_pack(&dirs),
        Err(error) => Err(error.to_string()),
    };
    match chosen {
        Ok(Some((running, pack))) => {
            if baton_i18n::install(pack) {
                let _ = RUNNING.set(running);
            }
        }
        Ok(None) => {}
        Err(error) => eprintln!("Couldn't load the chosen language, so it's English: {error}"),
    }
}

fn chosen_pack(dirs: &Dirs) -> Result<Option<(Running, Pack)>, String> {
    let prefs = std::fs::read(dirs.config.join("prefs.json")).unwrap_or_default();
    let prefs: Value = serde_json::from_slice(&prefs).unwrap_or_default();
    let Some(key) = prefs[PREF].as_str().filter(|key| *key != BASE) else { return Ok(None) };
    let (id, language) = key.split_once('/').ok_or_else(|| format!("{key:?} is no language"))?;
    let file = translation_file(&dirs.data, id, language)?;
    let told = |error: String| format!("{}: {error}", file.display());
    let pack = std::fs::read(&file).map_err(|error| error.to_string()).and_then(|bytes| Pack::parse(&bytes)).map_err(told)?;
    if pack.language() != language {
        return Err(told(format!("it is {}", pack.language())));
    }
    Ok(Some((Running { key: key.to_owned(), file }, pack)))
}

/// The file of the language in use, unless that is English.
pub fn file() -> Option<&'static Path> {
    RUNNING.get().map(|running| running.file.as_path())
}

/// The language in use, as the setting has it.
pub fn running() -> &'static str {
    RUNNING.get().map_or(BASE, |running| &running.key)
}

/// A language to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Language {
    /// As the setting has it.
    pub key: String,
    /// `ko`, `pt-BR`.
    pub tag: String,
    /// In the language itself.
    pub name: SharedString,
}

impl Language {
    pub fn english() -> Self {
        Self { key: BASE.into(), tag: BASE.into(), name: "English".into() }
    }
}

/// The setting for a language of an extension.
pub fn key(extension: &str, language: &str) -> String {
    format!("{extension}/{language}")
}

fn languages_of(extension: &InstalledExtension) -> impl Iterator<Item = Language> {
    let translations = if extension.enabled { extension.manifest.translations() } else { Vec::new() };
    let id = &extension.manifest.id;
    translations.into_iter().map(move |one| Language { key: key(id, &one.language), tag: one.language, name: one.name.into() })
}

/// The languages of the extensions in use, without English.
pub fn installed(cx: &App) -> Vec<Language> {
    themes::installed(cx).iter().flat_map(languages_of).collect()
}

/// The languages of one extension; none while it is off.
pub fn of_extension(id: &str, cx: &App) -> Vec<Language> {
    themes::installed(cx).iter().filter(|one| one.manifest.id == id).flat_map(languages_of).collect()
}

/// Whether the user has chosen a language, be it English.
pub fn is_chosen(cx: &App) -> bool {
    Prefs::get(PREF, cx).is_string()
}

/// The language of the next start, as the setting has it, going by what is `installed`.
pub fn next(installed: &[Language], cx: &App) -> String {
    let chosen = Prefs::get(PREF, cx);
    let chosen = chosen.as_str().filter(|key| installed.iter().any(|language| language.key == *key));
    chosen.unwrap_or(BASE).to_owned()
}

fn save(key: &str, cx: &mut App) {
    Prefs::set(PREF, json!(key), cx);
}

/// Dismisses the offer of another language for good.
pub fn keep_english(cx: &mut App) {
    save(BASE, cx);
}

/// Saves the user's choice and asks for the restart it needs, if any.
pub fn choose(language: &Language, frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
    save(&language.key, cx);
    ask(language, frame, window, cx);
}

/// Saves the choice of a user who has agreed to the restart. Asks only if that interrupts agents or loses changes.
pub fn switch(language: &Language, frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
    save(&language.key, cx);
    match update::at_stake(frame, cx) {
        None => restart(frame, cx),
        Some(_) => ask(language, frame, window, cx),
    }
}

/// Asks whether to restart in this language, unless it is the one in use; only a yes changes the setting.
pub fn ask(language: &Language, frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
    if language.key == running() || frame.read(cx).asking || crate::windows::is_asking(cx) {
        return;
    }
    frame.update(cx, |frame, _| frame.asking = true);
    let (frame, language) = (frame.clone(), language.clone());
    window.open_alert_dialog(cx, move |dialog, _, cx| {
        let (agreed, closed, key) = (frame.clone(), frame.clone(), language.key.clone());
        let dialog = match update::at_stake(&frame, cx) {
            Some(note) => dialog.description(note),
            None => dialog,
        };
        dialog
            .centered()
            .title(t!("Restart Baton to use {language}?", language = language.name))
            .confirm()
            .ok_text(t!("Restart"))
            .cancel_text(t!("Later"))
            .on_ok(move |_, _, cx| {
                save(&key, cx);
                restart(&agreed, cx);
                true
            })
            .on_close(move |_, _, cx| closed.update(cx, |frame, _| frame.asking = false))
    });
}

fn restart(frame: &Entity<Frame>, cx: &mut App) {
    // The next start goes by it.
    Prefs::flush(cx);
    frame.read(cx).updates.clone().update(cx, |updates, cx| updates.relaunch(cx));
}

/// How well an offered language suits the system's: less is better, `None` not at all.
pub fn fit(system: &str, offered: &str) -> Option<u8> {
    let (system, offered) = (Tag::read(system), Tag::read(offered));
    if system.primary != offered.primary || matches!((&system.script, &offered.script), (Some(a), Some(b)) if a != b) {
        return None;
    }
    Some(match () {
        _ if system.region == offered.region => 0,
        // `ko-KR` → `ko`
        _ if offered.region.is_none() => 1,
        // `pt-PT` → `pt-BR`
        _ => 2,
    })
}

pub fn is_english(system: &str) -> bool {
    Tag::read(system).primary == BASE
}

/// The parts of a language tag that matter here, in lower case.
struct Tag {
    primary: String,
    script: Option<String>,
    region: Option<String>,
}

impl Tag {
    /// Also reads `ko_KR.UTF-8`.
    fn read(tag: &str) -> Self {
        let tag = tag.split(['.', '@']).next().unwrap_or_default().to_lowercase();
        let mut parts = tag.split(['-', '_']);
        let primary = parts.next().unwrap_or_default().to_owned();
        let (mut script, mut region) = (None, None);
        for part in parts {
            match part.len() {
                4 if script.is_none() && region.is_none() => script = Some(part.to_owned()),
                2 | 3 if region.is_none() => region = Some(part.to_owned()),
                _ => {}
            }
        }
        // Chinese is written in two ways, which its tags often leave to the country.
        if primary == "zh" && script.is_none() {
            let traditional = matches!(region.as_deref(), Some("tw" | "hk" | "mo"));
            script = Some(if traditional { "hant" } else { "hans" }.to_owned());
        }
        Self { primary, script, region }
    }
}

#[cfg(test)]
#[path = "language_tests.rs"]
pub mod tests;
