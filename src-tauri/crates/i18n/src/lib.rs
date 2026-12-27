//! The texts Baton shows, in the user's language.
//!
//! The code says everything in English, and that English is the key a translation is found by:
//!
//! ```
//! # use baton_i18n::{mark, t, tc, text, tn};
//! # let (name, files) = ("a.txt", vec![1, 2]);
//! t!("Open folder…");                                       // &'static str
//! t!("Deleted “{name}”.", name);                            // String; `name` is a variable
//! t!("Deleted “{name}”.", name = name.to_uppercase());      // or any expression
//! tn!(files.len(), "{n} file", "{n} files");                // depends on a number
//! tc!("git state", "Open");                                 // the same English meaning two things
//! const TITLE: &str = mark!("Settings");                    // where only a constant can be
//! text(TITLE);                                              // …translated where it is shown
//! ```
//!
//! A [`Pack`] holds one language. It is installed once, before anything is shown; another language needs a
//! restart, so a text may be kept. What a pack doesn't have stays English. `npm run texts` collects every key
//! into `native/locales/en.json`, which translators copy.

use std::{collections::HashMap, fmt::Display, sync::OnceLock};

/// The language of the texts in the code.
pub const BASE: &str = "en";
pub const MAX_PACK_BYTES: usize = 2 * 1024 * 1024;
/// Keys of the texts inside gpui-component, which has its own ids and `%{name}` placeholders.
pub const COMPONENT_PREFIX: &str = "gpui_component.";

static PACK: OnceLock<Pack> = OnceLock::new();

/// The language of a pack, as CLDR's plural rules name its forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    Zero,
    One,
    Two,
    Few,
    Many,
    Other,
}

impl Form {
    fn read(name: &str) -> Option<Self> {
        Some(match name {
            "zero" => Self::Zero,
            "one" => Self::One,
            "two" => Self::Two,
            "few" => Self::Few,
            "many" => Self::Many,
            "other" => Self::Other,
            _ => return None,
        })
    }

    /// CLDR's rules for whole numbers. A language that isn't listed has "one" for 1 and "other".
    fn of(language: &str, n: u64) -> Self {
        let (ten, hundred) = (n % 10, n % 100);
        let few = (2..=4).contains(&ten) && !(12..=14).contains(&hundred);
        match language.split(['-', '_']).next().unwrap_or_default() {
            "ko" | "ja" | "zh" | "vi" | "th" | "id" | "ms" => Self::Other,
            "fr" | "pt" | "hi" | "fa" if n < 2 => Self::One,
            "ru" | "uk" | "be" => match () {
                _ if ten == 1 && hundred != 11 => Self::One,
                _ if few => Self::Few,
                _ => Self::Many,
            },
            "sr" | "hr" | "bs" => match () {
                _ if ten == 1 && hundred != 11 => Self::One,
                _ if few => Self::Few,
                _ => Self::Other,
            },
            "pl" => match () {
                _ if n == 1 => Self::One,
                _ if few => Self::Few,
                _ => Self::Many,
            },
            "cs" | "sk" if (2..=4).contains(&n) => Self::Few,
            "he" if n == 2 => Self::Two,
            "ar" => match () {
                _ if n == 0 => Self::Zero,
                _ if n == 1 => Self::One,
                _ if n == 2 => Self::Two,
                _ if (3..=10).contains(&hundred) => Self::Few,
                _ if hundred >= 11 => Self::Many,
                _ => Self::Other,
            },
            _ if n == 1 => Self::One,
            _ => Self::Other,
        }
    }
}

#[derive(Debug)]
struct Entry {
    other: String,
    /// The forms besides "other".
    forms: Vec<(Form, String)>,
}

/// The translations into one language, read from its JSON file:
/// `{ "language": "ko", "texts": { "Open folder…": "폴더 열기…", "{n} files": { "other": "파일 {n}개" } } }`.
#[derive(Debug)]
pub struct Pack {
    language: String,
    texts: HashMap<String, Entry>,
}

impl Pack {
    /// Entries that can't be used are left out, so that their English is shown: other types, empty texts, and
    /// those with a placeholder that the English doesn't have, which could not be filled in.
    pub fn parse(json: &[u8]) -> Result<Self, String> {
        if json.len() > MAX_PACK_BYTES {
            return Err("The language pack is larger than 2 MB.".into());
        }
        let value: serde_json::Value = serde_json::from_slice(json).map_err(|error| error.to_string())?;
        let language = value["language"].as_str().filter(|language| valid_language(language));
        let language = language.ok_or("The language pack doesn't name its language.")?.to_owned();
        let texts = value["texts"].as_object().ok_or("The language pack has no texts.")?;
        let entry = |key: &str, value: &serde_json::Value| -> Option<Entry> {
            let usable = |text: &serde_json::Value| -> Option<String> {
                let text = text.as_str().filter(|text| !text.trim().is_empty())?;
                let known = key.starts_with(COMPONENT_PREFIX)
                    || placeholders(text).iter().all(|name| *name == "n" || placeholders(key).contains(name));
                known.then(|| text.to_owned())
            };
            match value.as_object() {
                None => Some(Entry { other: usable(value)?, forms: Vec::new() }),
                Some(forms) => Some(Entry {
                    other: usable(forms.get("other")?)?,
                    forms: forms.iter().filter_map(|(form, text)| Some((Form::read(form)?, usable(text)?))).collect(),
                }),
            }
        };
        let texts = texts.iter().filter_map(|(key, value)| Some((key.clone(), entry(key, value)?))).collect();
        Ok(Self { language, texts })
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.texts.get(key).map(|entry| entry.other.as_str())
    }

    pub fn plural(&self, key: &str, n: u64) -> Option<&str> {
        let entry = self.texts.get(key)?;
        let form = Form::of(&self.language, n);
        Some(entry.forms.iter().find(|(own, _)| *own == form).map_or(&entry.other, |(_, text)| text))
    }

    /// The texts of gpui-component, by their id there.
    pub fn component_texts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.texts.iter().filter_map(|(key, entry)| Some((key.strip_prefix(COMPONENT_PREFIX)?, entry.other.as_str())))
    }
}

/// `ko`, `pt-BR`, `zh-Hant`.
pub fn valid_language(language: &str) -> bool {
    let mut parts = language.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && language.len() <= 16
        && parts.all(|part| (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Shows everything in this language from now on. Only the first call counts: call it before the first window.
pub fn install(pack: Pack) -> bool {
    PACK.set(pack).is_ok()
}

pub fn installed() -> Option<&'static Pack> {
    PACK.get()
}

/// The language that is shown, for example `en` or `ko`.
pub fn language() -> &'static str {
    installed().map_or(BASE, Pack::language)
}

/// The translation of a text marked with [`mark!`], or the text itself.
pub fn text(english: &'static str) -> &'static str {
    text_in(english, english)
}

/// The translation of a text that isn't in the code but in data from elsewhere, if the pack has it as `context|text`.
pub fn data_text<'a>(context: &str, text: &'a str) -> &'a str {
    installed().and_then(|pack| pack.text(&format!("{context}|{text}"))).unwrap_or(text)
}

#[doc(hidden)]
pub fn text_in(key: &str, english: &'static str) -> &'static str {
    installed().and_then(|pack| pack.text(key)).unwrap_or(english)
}

#[doc(hidden)]
pub fn plural(n: u64, one: &'static str, other: &'static str) -> &'static str {
    let english = if n == 1 { one } else { other };
    installed().and_then(|pack| pack.plural(other, n)).unwrap_or(english)
}

/// Puts the values in. `{{` and `}}` are braces.
#[doc(hidden)]
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let brace = &rest[at..=at];
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            out.push_str(brace);
            rest = after;
            continue;
        }
        let found = rest.split_once('}').and_then(|(name, after)| {
            let (_, value) = values.iter().find(|(own, _)| *own == name)?;
            Some((value, after))
        });
        match found {
            Some((value, after)) if brace == "{" => {
                let _ = write!(out, "{value}");
                rest = after;
            }
            _ => out.push_str(brace),
        }
    }
    out.push_str(rest);
    out
}

fn placeholders(template: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            rest = after;
        } else if let Some((name, after)) = rest.split_once('}') {
            names.push(name);
            rest = after;
        }
    }
    names
}

/// Whether the placeholders of a text are exactly these names; run by the compiler.
#[doc(hidden)]
pub const fn matches_names(template: &str, names: &[&str], all: bool) -> bool {
    let text = template.as_bytes();
    let mut used = [false; 16];
    assert!(names.len() <= used.len(), "too many values");
    let mut at = 0;
    while at < text.len() {
        if text[at] == b'{' && at + 1 < text.len() && text[at + 1] == b'{' {
            at += 2;
            continue;
        }
        if text[at] == b'{' {
            let start = at + 1;
            let mut end = start;
            while end < text.len() && text[end] != b'}' {
                end += 1;
            }
            let (mut name, mut found) = (0, false);
            while name < names.len() {
                if same(text, start, end, names[name].as_bytes()) {
                    used[name] = true;
                    found = true;
                }
                name += 1;
            }
            if !found {
                return false;
            }
            at = end;
        }
        at += 1;
    }
    let mut name = 0;
    while all && name < names.len() {
        if !used[name] {
            return false;
        }
        name += 1;
    }
    true
}

const fn same(text: &[u8], start: usize, end: usize, name: &[u8]) -> bool {
    if end - start != name.len() {
        return false;
    }
    let mut at = 0;
    while at < name.len() {
        if text[start + at] != name[at] {
            return false;
        }
        at += 1;
    }
    true
}

/// A text in the user's language: `t!("Close")` is a `&'static str`, `t!("Close {name}", name)` a `String`.
#[macro_export]
macro_rules! t {
    ($text:literal $(,)?) => {
        $crate::text($text)
    };
    ($text:literal, $($values:tt)+) => {
        $crate::fill_in!([$text] true, $crate::text($text), $($values)+)
    };
}

/// As [`t!`], for a text that needs different translations in different places: `tc!("git state", "Open")`.
/// Its key is `git state|Open`.
#[macro_export]
macro_rules! tc {
    ($context:literal, $text:literal $(,)?) => {
        $crate::text_in(concat!($context, "|", $text), $text)
    };
    ($context:literal, $text:literal, $($values:tt)+) => {
        $crate::fill_in!([$text] true, $crate::text_in(concat!($context, "|", $text), $text), $($values)+)
    };
}

/// A text that depends on a whole number, called `{n}` in it: `tn!(count, "{n} file", "{n} files")`, with
/// further values as in [`t!`]. Its key is the second text.
#[macro_export]
macro_rules! tn {
    ($n:expr, $one:literal, $other:literal $(, $name:ident $(= $value:expr)?)* $(,)?) => {{
        const _: () = assert!($crate::matches_names($one, &["n" $(, stringify!($name))*], false), "a placeholder has no value");
        let n = $n as u64;
        $crate::fill_in!([$other] false, $crate::plural(n, $one, $other), n $(, $name $(= $value)?)*)
    }};
}

/// Marks a text in a constant for translation; show it with [`text`].
#[macro_export]
macro_rules! mark {
    ($text:literal) => {
        $text
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! fill_in {
    ([$text:literal] $all:literal, $template:expr, $($name:ident $(= $value:expr)?),+ $(,)?) => {{
        const _: () = assert!(
            $crate::matches_names($text, &[$(stringify!($name)),+], $all),
            "the placeholders and the values of a text differ"
        );
        match ($template, ($(&$crate::value!($name $(= $value)?),)+)) {
            (template, ($($name,)+)) => $crate::fill(template, &[$((stringify!($name), $name as &dyn ::std::fmt::Display)),+]),
        }
    }};
}

#[doc(hidden)]
#[macro_export]
macro_rules! value {
    ($name:ident) => {
        $name
    };
    ($name:ident = $value:expr) => {
        $value
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(texts: serde_json::Value) -> Pack {
        Pack::parse(serde_json::json!({ "language": "ko", "texts": texts }).to_string().as_bytes()).unwrap()
    }

    #[test]
    fn english_is_shown_without_a_pack() {
        let name = "a.txt";
        assert_eq!(t!("Open"), "Open");
        assert_eq!(t!("Deleted “{name}”.", name), "Deleted “a.txt”.");
        assert_eq!(t!("{a} of {b}{{}}", a = 1 + 1, b = name.len()), "2 of 5{}");
        assert_eq!(tc!("state", "Open"), "Open");
        assert_eq!(tc!("state", "Open {x}", x = 'y'), "Open y");
        let count = |n: usize| tn!(n, "{n} file in {name}", "{n} files in {name}", name);
        assert_eq!((count(0), count(1), count(2)), ("0 files in a.txt".into(), "1 file in a.txt".into(), "2 files in a.txt".into()));
        assert_eq!(tn!(1, "One file", "{n} files"), "One file");
        assert_eq!(language(), "en");
    }

    #[test]
    fn values_are_not_filled_in_again() {
        assert_eq!(fill("{a} {b} {c} }", &[("a", &"{b}"), ("b", &"{{")]), "{b} {{ {c} }");
    }

    #[test]
    fn a_pack_keeps_only_what_can_be_shown() {
        let pack = pack(serde_json::json!({
            "Open": "열기",
            "state|Open": "열림",
            "Deleted {name}": "{name} 삭제",
            "Bad {name}": "{nome} 나쁨",
            "Empty": " ",
            "Number": 3,
            "{n} files": { "other": "파일 {n}개" },
            "gpui_component.Dialog.ok": "확인",
            "gpui_component.Diff.SourceLine": "%{side} %{line}번째 줄",
        }));
        assert_eq!(pack.text("Open"), Some("열기"));
        assert_eq!(pack.text("state|Open"), Some("열림"));
        assert_eq!(pack.text("Deleted {name}"), Some("{name} 삭제"));
        assert_eq!((pack.text("Bad {name}"), pack.text("Empty"), pack.text("Number")), (None, None, None));
        assert_eq!(pack.plural("{n} files", 1), Some("파일 {n}개"));
        assert_eq!(pack.component_texts().count(), 2);
    }

    #[test]
    fn a_pack_needs_a_language_and_texts() {
        for bad in ["", "[]", "{}", r#"{"language":"KO","texts":{}}"#, r#"{"language":"ko"}"#, r#"{"language":"../x","texts":{}}"#] {
            assert!(Pack::parse(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(["ko", "pt-BR", "zh-Hant", "fil"].into_iter().all(valid_language));
    }

    #[test]
    fn plural_forms_follow_the_language() {
        let forms = |language, numbers: &[u64]| numbers.iter().map(|n| Form::of(language, *n)).collect::<Vec<_>>();
        use Form::*;
        assert_eq!(forms("ru", &[1, 2, 5, 11, 12, 21, 22]), [One, Few, Many, Many, Many, One, Few]);
        assert_eq!(forms("pl", &[1, 2, 5, 21, 22]), [One, Few, Many, Many, Few]);
        assert_eq!(forms("fr", &[0, 1, 2]), [One, One, Other]);
        assert_eq!(forms("pt-BR", &[0, 2]), [One, Other]);
        assert_eq!(forms("ko", &[1, 2]), [Other, Other]);
        assert_eq!(forms("de", &[0, 1, 2]), [Other, One, Other]);
        assert_eq!(forms("ar", &[0, 1, 2, 3, 11, 100]), [Zero, One, Two, Few, Many, Other]);
        let json = br#"{"language":"ru","texts":{"{n} files":{"one":"{n} fail","few":"{n} faila","other":"{n} failov"}}}"#;
        let pack = Pack::parse(json).unwrap();
        let shown: Vec<_> = [1, 3, 5].map(|n| pack.plural("{n} files", n).unwrap()).into();
        assert_eq!(shown, ["{n} fail", "{n} faila", "{n} failov"]);
    }
}
