//! Offers the system's language, once: a card above the content when the registry has a language pack for it and
//! no language was ever chosen. Its words come from the registry, in that language. Without a connection nothing
//! happens, and the next start looks again.

use std::time::Duration;

use baton_core::extensions::{RegistryEntry, TranslationOffer};
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    spinner::Spinner,
};

use crate::{
    extensions_store::{ExtensionsStore, version_notice},
    language::{self, Language},
    prefs::Prefs,
    shell_frame::Frame,
    theme::{text, tokens},
};

/// The start of the app comes first.
const LOOK_AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
struct Found {
    extension: String,
    language: Language,
    words: TranslationOffer,
}

pub struct LanguageOffer {
    extensions: Entity<ExtensionsStore>,
    /// The system's language, once it is time to look.
    system: Option<String>,
    found: Option<Found>,
    /// The user has agreed and the pack is being installed.
    accepted: bool,
    _subscriptions: [Subscription; 2],
}

impl LanguageOffer {
    /// Does nothing until [`start`].
    pub fn new(extensions: Entity<ExtensionsStore>, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&extensions, |this, _, cx| this.look(cx)),
            // Another choice in the settings ends the offer.
            cx.observe_global::<Prefs>(|this, cx| this.look(cx)),
        ];
        Self { extensions, system: None, found: None, accepted: false, _subscriptions: subscriptions }
    }

    fn begin(&mut self, system: String, cx: &mut Context<Self>) {
        self.system = Some(system);
        let english = self.system.as_deref().is_none_or(language::is_english);
        if !english && !language::is_chosen(cx) {
            self.extensions.update(cx, |extensions, cx| extensions.ensure_catalog(cx));
            self.look(cx);
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let Some(system) = &self.system else { return };
        let extensions = self.extensions.read(cx);
        let found = (!language::is_chosen(cx)).then(|| {
            // One that is installed but off was turned off by the user.
            let off = |id: &str| extensions.extension(id, cx).is_some_and(|one| one.enabled == Some(false));
            find(system, extensions.entries(cx).unwrap_or_default().iter().filter(|entry| !off(&entry.id)))
        });
        let found = found.flatten();
        // After an error it is as if the user had said nothing: the pack may yet be installed from elsewhere.
        let accepted = self.accepted && found.as_ref().is_some_and(|found| extensions.failure(&found.extension).is_none());
        // Also for how far the install is.
        if found.is_some() || self.found.is_some() {
            cx.notify();
        }
        (self.found, self.accepted) = (found, accepted);
    }
}

/// The language that suits the system best.
fn find<'a>(system: &str, entries: impl Iterator<Item = &'a RegistryEntry>) -> Option<Found> {
    if language::is_english(system) {
        return None;
    }
    let usable = entries.filter(|entry| version_notice(entry.baton.as_deref(), env!("CARGO_PKG_VERSION")).is_none());
    let all = usable.flat_map(|entry| entry.translations.iter().map(move |one| (entry, one)));
    let fitting = all.filter_map(|(entry, one)| Some((language::fit(system, &one.language)?, entry, one, one.offer.as_ref()?)));
    let (_, entry, one, words) = fitting.min_by_key(|(fit, ..)| *fit)?;
    let key = language::key(&entry.id, &one.language);
    let language = Language { key, tag: one.language.clone(), name: one.name.clone().into() };
    Some(Found { extension: entry.id.clone(), language, words: words.clone() })
}

/// Looks for the `system`'s language soon after everything of another app has `moved` in, which has a dialog open.
pub fn start(frame: &Entity<Frame>, moved: Task<()>, system: Option<String>, cx: &mut App) {
    let offer = frame.read(cx).language_offer.downgrade();
    cx.spawn(async move |cx| {
        moved.await;
        cx.background_executor().timer(LOOK_AFTER).await;
        let Some(system) = system else { return };
        let _ = offer.update(cx, |offer, cx| offer.begin(system, cx));
    })
    .detach();
}

fn accept(frame: &Entity<Frame>, found: &Found, window: &mut Window, cx: &mut App) {
    let there = language::of_extension(&found.extension, cx).into_iter().find(|one| one.key == found.language.key);
    if let Some(language) = there {
        return language::switch(&language, frame, window, cx);
    }
    let offer = frame.read(cx).language_offer.clone();
    let extensions = offer.read(cx).extensions.clone();
    extensions.update(cx, |extensions, cx| extensions.install(&found.extension, window, cx));
    // Not if it asks something first: then it is installed like any other, with a question about the restart.
    let started = extensions.read(cx).busy(&found.extension).is_some();
    offer.update(cx, |offer, cx| {
        offer.accepted = started;
        cx.notify();
    });
}

/// After an extension was installed. If it is a language pack, changes to its language: at once if the user accepted
/// the offer, after a question if they installed it themselves.
pub fn on_installed(frame: &Entity<Frame>, id: &str, window: &mut Window, cx: &mut App) {
    let languages = language::of_extension(id, cx);
    let offer = frame.read(cx).language_offer.clone();
    let accepted = offer.update(cx, |offer, _| {
        let accepted = std::mem::take(&mut offer.accepted);
        offer.found.as_ref().filter(|found| accepted && found.extension == id).map(|found| found.language.key.clone())
    });
    if let Some(language) = languages.iter().find(|one| Some(&one.key) == accepted.as_ref()) {
        return language::switch(language, frame, window, cx);
    }
    let system = offer.read(cx).system.clone().unwrap_or_default();
    // The first one if none suits.
    if let Some(language) = languages.iter().min_by_key(|one| language::fit(&system, &one.tag).unwrap_or(u8::MAX)) {
        language::ask(language, frame, window, cx);
    }
}

/// `None` while there is nothing to offer.
pub fn card(frame: &Entity<Frame>, cx: &App) -> Option<impl IntoElement + use<>> {
    let offer = frame.read(cx).language_offer.read(cx);
    let found = offer.found.clone()?;
    let t = tokens(cx);
    let extensions = offer.extensions.read(cx);
    let working = extensions.busy(&found.extension).is_some();
    let failure = extensions.failure(&found.extension).map(|failure| failure.text.clone());
    let texts = div()
        .flex_1()
        .min_w(px(180.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(found.words.offer.clone()))
        .children(failure.map(|failure| {
            div().debug_selector(|| "language-offer-error".into()).text_size(text(12.)).text_color(t.danger).child(failure)
        }));
    let button = |id: &'static str, label: &str| {
        Button::new(id).debug_selector(move || id.into()).small().label(label.to_owned())
    };
    let (dismiss, go) = (button("language-offer-dismiss", &found.words.dismiss), button("language-offer-go", &found.words.accept));
    let frame = frame.clone();
    let actions = div().flex().flex_none().flex_wrap().items_center().gap(px(6.));
    let actions = if working {
        actions.child(Spinner::new().small())
    } else {
        let dismiss = dismiss.on_click(|_, _, cx| language::keep_english(cx));
        actions.child(dismiss).child(go.primary().on_click(move |_, window, cx| accept(&frame, &found, window, cx)))
    };
    let card = div()
        .debug_selector(|| "language-offer".into())
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(10.))
        .border_1()
        .border_color(t.accent)
        .bg(t.accent_soft)
        .text_size(text(13.));
    Some(card.child(texts).child(actions))
}

#[cfg(test)]
#[path = "language_offer_tests.rs"]
mod tests;
