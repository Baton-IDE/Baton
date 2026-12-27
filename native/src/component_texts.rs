//! The texts inside `gpui-component` in Baton's language, through `rust-i18n`'s extension hook.
//!
//! What the installed language pack has for them (`gpui_component.` keys) comes first. The library brings
//! translations of its own for some languages, which show for the rest; then English.

use std::{
    borrow::Cow,
    collections::HashMap,
    sync::{Once, OnceLock},
};

use rust_i18n::Backend;

const NAMESPACE: &str = "gpui_component";
const PREFIX: &str = "gpui_component.";

/// What `src/combobox.rs:585` asks for isn't in the library's own files, where it is `ComboBox`.
const MISSING: (&str, &str) = ("Combobox.placeholder", "Please select");

struct Texts {
    /// As the library calls the language.
    locale: String,
    texts: HashMap<String, String>,
}

impl Texts {
    fn new<'a>(language: &str, texts: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let texts = texts.map(|(key, text)| (key.to_owned(), text.to_owned())).collect();
        Self { locale: locale(language), texts }
    }

    fn text(&self, locale: &str, key: &str) -> Option<&str> {
        let own = (locale == self.locale).then(|| self.texts.get(key)).flatten();
        own.map(String::as_str).or_else(|| (locale == baton_i18n::BASE && key == MISSING.0).then_some(MISSING.1))
    }
}

impl Backend for Texts {
    fn available_locales(&self) -> Vec<Cow<'_, str>> {
        vec![Cow::Borrowed(&self.locale)]
    }

    fn translate(&self, locale: &str, key: &str) -> Option<Cow<'_, str>> {
        self.text(locale, key.strip_prefix(PREFIX)?).map(Cow::Borrowed)
    }

    fn messages_for_locale(&self, locale: &str) -> Option<Vec<(Cow<'_, str>, Cow<'_, str>)>> {
        let texts = self.texts.iter().filter(|_| locale == self.locale);
        let texts: Vec<_> = texts.map(|(key, text)| (Cow::Owned(format!("{PREFIX}{key}")), Cow::Borrowed(text.as_str()))).collect();
        (!texts.is_empty()).then_some(texts)
    }
}

/// The library names its translations by country and finds those of a longer tag (`ja-JP` → `ja`) itself.
fn locale(language: &str) -> String {
    let (primary, rest) = language.split_once('-').unwrap_or((language, ""));
    let has = |part: &str| rest.split('-').any(|own| own.eq_ignore_ascii_case(part));
    match primary {
        "zh" if has("HK") || has("MO") => "zh-HK",
        "zh" if has("TW") || has("Hant") => "zh-TW",
        "zh" => "zh-CN",
        "pt" => "pt-BR",
        _ => language,
    }
    .to_owned()
}

/// Shows them in the language of the installed pack. Call it after `baton_i18n::install` and `gpui_component::init`.
pub fn install() {
    static ONCE: Once = Once::new();
    static TEXTS: OnceLock<Texts> = OnceLock::new();
    ONCE.call_once(|| {
        let texts = TEXTS.get_or_init(|| match baton_i18n::installed() {
            Some(pack) => Texts::new(pack.language(), pack.component_texts()),
            None => Texts::new(baton_i18n::BASE, std::iter::empty()),
        });
        gpui_component::_rust_i18n_extend(texts, NAMESPACE);
        gpui_component::set_locale(&texts.locale);
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// Its keys are in no file of the library; it looks them up all the same.
    const EXTRA: [&str; 2] = ["Copy", MISSING.0];

    fn english() -> BTreeMap<String, String> {
        serde_json::from_str(include_str!("../locales/components.json")).unwrap()
    }

    /// Fails when an update of the library brings, changes or drops texts; then `components.json` needs the same.
    #[test]
    fn the_listed_texts_are_those_of_the_library() {
        let listed = english();
        let library = gpui_component::_rust_i18n_backend().messages_for_locale("en").unwrap();
        let library: BTreeMap<String, String> = library.into_iter().map(|(key, text)| (key.into(), text.into())).collect();
        let (extra, own): (BTreeMap<_, _>, _) = listed.into_iter().partition(|(key, _)| EXTRA.contains(&key.as_str()));
        assert_eq!(own, library);
        assert_eq!(extra.len(), EXTRA.len());
        assert_eq!(extra[MISSING.0], MISSING.1);
    }

    #[test]
    fn a_pack_comes_before_the_library() {
        let texts = Texts::new("zh-Hant", [("Dialog.ok", "好"), ("Dialog.cancel", "不")].into_iter());
        assert_eq!(texts.locale, "zh-TW");
        assert_eq!(texts.translate("zh-TW", "gpui_component.Dialog.ok").as_deref(), Some("好"));
        assert_eq!(texts.translate("zh-TW", "gpui_component.Input.Cut"), None, "the library has it");
        assert_eq!(texts.translate("en", "gpui_component.Dialog.ok"), None);
        assert_eq!(texts.translate("en", "gpui_component.Combobox.placeholder").as_deref(), Some("Please select"));
        assert_eq!(texts.messages_for_locale("zh-TW").unwrap().len(), 2);
        assert!(texts.messages_for_locale("en").is_none());
        assert_ne!(gpui_component::_rust_i18n_translate("zh-TW", "Input.Cut"), "Cut");
    }

    #[test]
    fn languages_are_called_as_in_the_library() {
        for (language, name) in [
            ("ko", "ko"),
            ("ja", "ja"),
            ("zh-Hans", "zh-CN"),
            ("zh", "zh-CN"),
            ("zh-Hant-HK", "zh-HK"),
            ("zh-TW", "zh-TW"),
            ("pt-PT", "pt-BR"),
        ] {
            assert_eq!(locale(language), name, "{language}");
        }
    }

    /// Tests run without a pack, whatever else they do.
    #[test]
    fn without_a_pack_it_stays_english() {
        install();
        install();
        assert_eq!(&*gpui_component::locale(), "en");
        for (key, text) in english().into_iter().filter(|(key, _)| key != "Copy") {
            assert_eq!(gpui_component::_rust_i18n_translate("en", &key), text, "{key}");
        }
    }
}
