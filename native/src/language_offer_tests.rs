//! The offer, and the question after an install, in the whole window with a pretend backend.

use std::{cell::Cell, prelude::v1::test, rc::Rc};

use baton_core::extensions::Registry;
use serde_json::json;

use super::*;
use crate::{
    dialog_keys::press_enter,
    extensions_panel::tests::{App, open},
    language::{PREF, tests::pack},
};

fn registry() -> Registry {
    let pack = |id: &str, language: &str, name: &str| {
        json!({
            "id": id, "name": name, "version": "1.0.0", "files": [], "kinds": ["translations"],
            "translations": [{ "language": language, "name": name, "offer": format!("{name}?"), "accept": "네", "dismiss": "아니요" }]
        })
    };
    let mut later = pack("lang-ja", "ja", "日本語");
    later["baton"] = json!("99.0.0");
    let mut quiet = pack("lang-de", "de", "Deutsch");
    quiet["translations"][0].as_object_mut().unwrap().remove("accept");
    serde_json::from_value(json!({
        "version": 1,
        "extensions": [pack("lang-zh", "zh-Hans", "简体中文"), pack("lang-ko", "ko", "한국어"), later, quiet]
    }))
    .unwrap()
}

/// Nothing is going on that a restart would end.
fn rest(app: &mut App) {
    let store = app.frame.read_with(app.cx, |frame, _| frame.store.clone());
    store.update(app.cx, |store, _| {
        for session in &mut store.state.sessions {
            session.busy = false;
            session.tasks.clear();
        }
    });
}

fn restarts(app: &mut App) -> Rc<Cell<usize>> {
    let count = Rc::new(Cell::new(0));
    let counted = count.clone();
    app.cx.update(|_, cx| cx.on_app_restart(move |_| counted.set(counted.get() + 1)).detach());
    count
}

fn begin(app: &mut App, system: &str) {
    let system = Some(system.to_owned());
    app.cx.update(|_, cx| start(&app.frame, Task::ready(()), system, cx));
    app.cx.executor().advance_clock(LOOK_AFTER);
    app.cx.run_until_parked();
}

fn pref(app: &mut App) -> serde_json::Value {
    app.cx.update(|_, cx| Prefs::get(PREF, cx))
}

#[gpui::test]
fn accepting_installs_the_pack_and_restarts(cx: &mut TestAppContext) {
    let mut app = open("offer-accept", true, Vec::new(), cx);
    rest(&mut app);
    let restarts = restarts(&mut app);
    begin(&mut app, "ko-KR");
    assert!(app.api.take_calls()[0].starts_with("registry ") && !app.shown("language-offer"));
    app.answer_list(Ok(registry()));
    assert!(app.shown("language-offer"));

    // An error can be tried again.
    app.click("language-offer-go");
    assert_eq!(app.api.take_calls(), ["install lang-ko"]);
    assert!(!app.shown("language-offer-go"), "one at a time");
    app.finish(Err("no connection".into()));
    assert!(app.shown("language-offer-error") && pref(&mut app).is_null());
    app.click("language-offer-go");
    assert!(!app.shown("language-offer-error"));
    *app.api.installed.borrow_mut() = vec![pack("lang-ko", &[("ko", "한국어")])];
    app.finish(Ok(()));
    assert_eq!((pref(&mut app), restarts.get()), (json!("lang-ko/ko"), 1));
    assert!(!app.dialog() && !app.shown("language-offer"));
}

#[gpui::test]
fn running_work_is_asked_about_before_the_restart(cx: &mut TestAppContext) {
    let mut app = open("offer-work", true, vec![pack("lang-ko", &[("ko", "한국어")])], cx);
    let restarts = restarts(&mut app);
    begin(&mut app, "ko-KR");
    app.answer_list(Ok(registry()));
    app.api.take_calls();
    app.click("language-offer-go");
    assert!(app.api.take_calls().is_empty(), "it is installed already");
    assert_eq!((app.dialog(), restarts.get(), pref(&mut app)), (true, 0, json!("lang-ko/ko")));
    app.keys("escape");
    assert_eq!((app.dialog(), restarts.get(), app.shown("language-offer")), (false, 0, false));
}

#[gpui::test]
fn a_dismissed_offer_never_comes_back(cx: &mut TestAppContext) {
    let mut app = open("offer-dismiss", true, Vec::new(), cx);
    begin(&mut app, "ko-KR");
    app.answer_list(Ok(registry()));
    app.api.take_calls();
    app.click("language-offer-dismiss");
    assert_eq!((pref(&mut app), app.shown("language-offer")), (json!("en"), false));
    begin(&mut app, "ko-KR");
    assert!(!app.shown("language-offer"));
}

#[gpui::test]
fn only_a_language_that_suits_and_can_be_used_is_offered(cx: &mut TestAppContext) {
    let mut app = open("offer-none", true, Vec::new(), cx);
    begin(&mut app, "en-US");
    assert!(app.api.take_calls().is_empty(), "the list isn't even fetched");
    begin(&mut app, "zh-TW");
    app.answer_list(Ok(registry()));
    assert!(!app.shown("language-offer"), "Traditional, not Simplified");
    for (system, offered) in [("ja-JP", false), ("de-DE", false), ("fr-FR", false), ("zh-CN", true), ("ko", true)] {
        begin(&mut app, system);
        assert_eq!(app.shown("language-offer"), offered, "{system}");
    }
    app.cx.update(|_, cx| Prefs::set(PREF, json!("en"), cx));
    app.cx.run_until_parked();
    assert!(!app.shown("language-offer"), "chosen elsewhere");
}

#[gpui::test]
fn a_pack_that_was_turned_off_is_not_offered(cx: &mut TestAppContext) {
    let mut off = pack("lang-ko", &[("ko", "한국어")]);
    off.enabled = false;
    let mut app = open("offer-off", true, vec![off], cx);
    begin(&mut app, "ko-KR");
    app.answer_list(Ok(registry()));
    assert!(!app.shown("language-offer"));
}

#[gpui::test]
fn the_offer_waits_for_the_move_in_and_fails_quietly(cx: &mut TestAppContext) {
    let mut app = open("offer-waits", true, Vec::new(), cx);
    let moving = app.cx.update(|_, cx| {
        let timer = cx.background_executor().timer(LOOK_AFTER * 10);
        cx.spawn(async move |_| timer.await)
    });
    app.cx.update(|_, cx| start(&app.frame, moving, Some("ko-KR".into()), cx));
    app.cx.executor().advance_clock(LOOK_AFTER * 5);
    app.cx.run_until_parked();
    assert!(app.api.take_calls().is_empty());
    app.cx.executor().advance_clock(LOOK_AFTER * 5);
    app.cx.run_until_parked();
    app.cx.executor().advance_clock(LOOK_AFTER);
    app.cx.run_until_parked();
    assert_eq!(app.api.take_calls().len(), 1);
    app.answer_list(Err("no connection".into()));
    let notes = app.cx.update(|window, cx| gpui_component::WindowExt::notifications(window, cx).len());
    assert_eq!((app.shown("language-offer"), notes, app.dialog()), (false, 0, false));
}

#[gpui::test]
fn installing_a_pack_by_hand_asks_about_the_restart(cx: &mut TestAppContext) {
    let mut app = open("offer-by-hand", true, Vec::new(), cx);
    rest(&mut app);
    let restarts = restarts(&mut app);
    app.show_view();
    app.answer_list(Ok(registry()));
    app.api.take_calls();
    let installed = vec![pack("lang-ko", &[("ko", "한국어")])];

    app.click("install-lang-ko");
    *app.api.installed.borrow_mut() = installed.clone();
    app.finish(Ok(()));
    assert!(app.dialog());
    app.keys("escape");
    assert_eq!((app.dialog(), pref(&mut app), restarts.get()), (false, json!(null), 0));

    // Its page names the languages. An update asks nothing.
    app.click("installed-lang-ko");
    assert!(app.shown("page-language-ko") && app.shown("page-choose-language"));
    let mut newer = registry();
    newer.extensions[1].version = "1.1.0".into();
    app.click("extensions-refresh");
    app.answer_list(Ok(newer));
    app.click("update-lang-ko");
    app.finish(Ok(()));
    assert!(!app.dialog());

    // Removed and installed again.
    app.api.installed.borrow_mut().clear();
    app.click("extensions-refresh");
    app.answer_list(Ok(registry()));
    app.click("install-lang-ko");
    *app.api.installed.borrow_mut() = installed;
    app.finish(Ok(()));
    app.keys("tab");
    press_enter(app.cx);
    assert_eq!((pref(&mut app), restarts.get()), (json!("lang-ko/ko"), 1));
}

#[gpui::test]
fn the_settings_choose_among_the_packs(cx: &mut TestAppContext) {
    let mut off = pack("lang-fr", &[("fr", "Français")]);
    off.enabled = false;
    let mut app = open("offer-settings", true, vec![pack("lang-ko", &[("ko", "한국어")]), off], cx);
    rest(&mut app);
    let restarts = restarts(&mut app);
    app.keys("secondary-,");
    app.click("settings-tab-appearance");
    assert!(app.shown("language-en") && app.shown("language-lang-ko/ko") && !app.shown("language-lang-fr/fr"));
    assert!(!app.shown("language-waits"));

    app.click("language-lang-ko/ko");
    let asking = |app: &mut App| app.frame.read_with(app.cx, |frame, _| frame.asking);
    assert_eq!((asking(&mut app), pref(&mut app)), (true, json!("lang-ko/ko")));
    app.keys("escape");
    assert!(!asking(&mut app) && app.shown("language-waits"), "later, and the settings stay");
    app.click("language-en");
    assert_eq!((asking(&mut app), pref(&mut app), app.shown("language-waits")), (false, json!("en"), false));

    app.click("language-lang-ko/ko");
    app.keys("tab");
    press_enter(app.cx);
    assert_eq!(restarts.get(), 1);

    app.click("language-more");
    assert!(!app.dialog() && app.shown("installed-lang-ko"));
    // The choice stays when its pack is gone, for when it comes back.
    app.api.installed.borrow_mut().clear();
    app.click("extensions-refresh");
    assert_eq!(pref(&mut app), json!("lang-ko/ko"));
    assert_eq!(app.cx.update(|_, cx| language::next(&language::installed(cx), cx)), "en");
}
