//! Every toast goes through here, lining its icon up with its first line and recording
//! durable notices in [`crate::notices::Notices`].

use gpui::{App, InteractiveElement as _, Pixels, Styled as _, Window, px};
use gpui_component::{ActiveTheme as _, WindowExt as _, button::Button, notification::Notification};

use crate::notices::{self, NewNotice, NoticeAction, Target, Tone};

/// Where gpui-component puts the top of a toast's icon, whatever the padding is.
const ICON_TOP: Pixels = px(18.);
/// A fixed line height, so the centre of the first line is known.
const LINE_HEIGHT: Pixels = px(20.);

/// An in-app toast notification.
pub struct Toast {
    pub tone: Tone,
    pub title: Option<String>,
    pub body: String,
    pub target: Target,
    pub key: Option<String>,
    pub action: Option<NoticeAction>,
    pub autohide: bool,
    apply_id: Option<fn(Notification) -> Notification>,
}

impl Toast {
    pub fn new(tone: Tone, body: impl Into<String>) -> Self {
        Self {
            tone,
            title: None,
            body: body.into(),
            target: Target::None,
            key: None,
            action: None,
            autohide: true,
            apply_id: None,
        }
    }

    pub fn info(body: impl Into<String>) -> Self {
        Self::new(Tone::Info, body)
    }

    pub fn success(body: impl Into<String>) -> Self {
        Self::new(Tone::Success, body)
    }

    pub fn warning(body: impl Into<String>) -> Self {
        Self::new(Tone::Warning, body)
    }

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

    #[allow(dead_code)]
    pub fn key(mut self, key: impl Into<String>) -> Self {
        let key = key.into();
        self.key = (!key.is_empty()).then_some(key);
        self
    }

    pub fn action(mut self, label: impl Into<String>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.action = Some(NoticeAction::new(label, run));
        self
    }

    pub fn autohide(mut self, autohide: bool) -> Self {
        self.autohide = autohide;
        self
    }

    /// Gives the toast a stable `gpui-component` notification id so repeats replace it in place.
    pub fn id<T: 'static>(mut self) -> Self {
        self.apply_id = Some(|note| note.id::<T>());
        self
    }

    fn into_notification(self) -> Notification {
        let mut note = match self.tone {
            Tone::Info => Notification::info(self.body),
            Tone::Success => Notification::success(self.body),
            Tone::Warning => Notification::warning(self.body),
            Tone::Error => Notification::error(self.body),
        };
        if let Some(title) = self.title {
            note = note.title(title);
        }
        if let Some(action) = self.action {
            let label = action.label;
            let run = action.run;
            note = note.action(move |_, _, cx| {
                let run = run.clone();
                Button::new("toast-action")
                    .debug_selector(|| "toast-action".into())
                    .label(label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.dismiss(window, cx);
                        run(window, cx);
                    }))
            });
        }
        // Said last: `action` would make the toast stay, but the notification centre keeps it anyway.
        note = note.autohide(self.autohide);
        if let Some(apply_id) = self.apply_id {
            note = apply_id(note);
        }
        note
    }
}

/// Shows the toast and records it in the notification centre.
pub fn push(window: &mut Window, toast: Toast, cx: &mut App) {
    let entry = NewNotice {
        tone: toast.tone,
        title: toast.title.clone(),
        body: toast.body.clone(),
        target: toast.target.clone(),
        key: toast.key.clone(),
        action: toast.action.clone(),
    };
    notices::post(entry, cx);
    show(window, toast.into_notification(), cx);
}

/// Shows the toast without recording it in the notification centre (for immediate answers to a
/// click that mean nothing later, such as "Up to date" or "Nothing to replace.").
pub fn brief(window: &mut Window, toast: Toast, cx: &mut App) {
    show(window, toast.into_notification(), cx);
}

fn show(window: &mut Window, note: Notification, cx: &mut App) {
    // The icon is as large as the theme's font size. This padding makes the first line's centre
    // (padding + half a line) meet the icon's (its top + half the icon).
    let padding = ICON_TOP + (cx.theme().font_size - LINE_HEIGHT) / 2.;
    window.push_notification(note.line_height(LINE_HEIGHT).py(padding), cx);
}
