//! The choice of a language. Never installs a pack: that counts for the whole process, with every other test in it.

use std::prelude::v1::test;

use super::*;
use crate::code::tests::TempFolder;

/// An installed language pack with these languages.
pub fn pack(id: &str, languages: &[(&str, &str)]) -> InstalledExtension {
    let translations: Vec<_> =
        languages.iter().map(|(tag, name)| json!({ "language": tag, "name": name, "path": format!("{tag}.json") })).collect();
    let manifest = json!({ "id": id, "name": id, "version": "1.0.0", "contributes": { "translations": translations } });
    InstalledExtension {
        manifest: serde_json::from_value(manifest).unwrap(),
        enabled: true,
        installed_at: 1,
        source: String::new(),
        granted: Default::default(),
        origins: Default::default(),
    }
}

#[test]
fn the_chosen_pack_is_found_or_the_reason_told() {
    let manifest = serde_json::to_string(&pack("lang-ko", &[("ko", "한국어"), ("ja", "日本語"), ("de", "Deutsch")]).manifest).unwrap();
    let folder = TempFolder::new(
        "language-start",
        &[
            ("data/extensions/lang-ko/extension.json", manifest.as_str()),
            ("data/extensions/lang-ko/ko.json", r#"{ "language": "ko", "texts": { "Restart": "다시 시작" } }"#),
            ("data/extensions/lang-ko/ja.json", "{"),
            ("data/extensions/lang-ko/de.json", r#"{ "language": "ko", "texts": {} }"#),
            ("config/prefs.json", ""),
        ],
    );
    let dirs = Dirs { config: folder.0.join("config"), data: folder.0.join("data") };
    let start = |prefs: &str| {
        std::fs::write(dirs.config.join("prefs.json"), prefs).unwrap();
        chosen_pack(&dirs).map(|found| found.map(|(running, pack)| (running.key, running.file, pack.text("Restart").map(str::to_owned))))
    };
    for english in ["", "{", "{}", r#"{ "language": "en" }"#, r#"{ "language": 3 }"#] {
        assert_eq!(start(english), Ok(None), "{english}");
    }
    let (key, file, text) = start(r#"{ "language": "lang-ko/ko" }"#).unwrap().unwrap();
    assert_eq!((key.as_str(), text.as_deref()), ("lang-ko/ko", Some("다시 시작")));
    assert!(file.ends_with("lang-ko/ko.json"));
    for broken in ["ko", "gone/ko", "lang-ko/fr", "lang-ko/ja", "lang-ko/de", "../lang-ko/ko"] {
        assert!(start(&json!({ "language": broken }).to_string()).is_err(), "{broken}");
    }
    std::fs::write(dirs.data.join("extensions/state.json"), r#"{ "lang-ko": { "enabled": false, "installedAt": 1, "source": "" } }"#).unwrap();
    assert!(start(r#"{ "language": "lang-ko/ko" }"#).is_err());
}

#[test]
fn languages_suit_by_tag_and_then_by_language() {
    for (system, offered, wanted) in [
        ("ko-KR", "ko", Some(1)),
        ("ko_KR.UTF-8", "ko", Some(1)),
        ("ko", "ko", Some(0)),
        ("pt-BR", "pt-BR", Some(0)),
        ("pt-PT", "pt-BR", Some(2)),
        ("zh-TW", "zh-Hans", None),
        ("zh-TW", "zh-Hant", Some(1)),
        ("zh-TW", "zh-TW", Some(0)),
        ("zh-Hant-HK", "zh-Hans", None),
        ("zh-HK", "zh", None),
        ("zh-CN", "zh-Hans", Some(1)),
        ("zh-Hans-CN", "zh-CN", Some(0)),
        ("ko-KR", "ja", None),
        ("de-DE", "de-AT", Some(2)),
        ("es-419", "es", Some(1)),
        ("C", "ko", None),
        ("", "ko", None),
    ] {
        assert_eq!(fit(system, offered), wanted, "{system} {offered}");
    }
    assert!(is_english("en-US") && is_english("en_GB.UTF-8") && !is_english("ko-KR") && !is_english("eng-x"));
}
