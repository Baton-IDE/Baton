//! Which desktop notifications are shown: a tab of the settings (`NotificationsPanel.tsx`).
//! The choices are stored under `notifications` in [`crate::prefs::Prefs`].

use gpui::{prelude::*, *};
use gpui_component::{Disableable as _, switch::Switch};

use crate::{notify::NotifySettings, prefs::Prefs, settings, theme::tokens};

#[derive(Clone, Copy)]
enum Field {
    Enabled,
    Turn,
    Permission,
    Task,
    Limit,
}

impl Field {
    fn id(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Turn => "turn",
            Self::Permission => "permission",
            Self::Task => "task",
            Self::Limit => "limit",
        }
    }

    fn get(self, s: NotifySettings) -> bool {
        match self {
            Self::Enabled => s.enabled,
            Self::Turn => s.turn,
            Self::Permission => s.permission,
            Self::Task => s.task,
            Self::Limit => s.limit,
        }
    }

    fn set(self, s: &mut NotifySettings, value: bool) {
        match self {
            Self::Enabled => s.enabled = value,
            Self::Turn => s.turn = value,
            Self::Permission => s.permission = value,
            Self::Task => s.task = value,
            Self::Limit => s.limit = value,
        }
    }
}

const KINDS: [(Field, &str, &str); 4] = [
    (Field::Turn, mark!("Response finished"), mark!("When a chat finishes responding or stops on an error")),
    (Field::Permission, mark!("Permission requests"), mark!("When an agent is waiting for permission to use a tool")),
    (Field::Task, mark!("Task finished or failed"), mark!("When a task given to a member finishes or fails")),
    (Field::Limit, mark!("Usage limits"), mark!("When a usage limit moves a task to another member or stops the lead")),
];

fn set_field(field: Field, value: bool, cx: &mut App) {
    let mut settings = NotifySettings::load(cx);
    field.set(&mut settings, value);
    settings.save(cx);
}

pub struct NotifyPanel {
    _subscription: Subscription,
}

impl NotifyPanel {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe_global::<Prefs>(|_, cx| cx.notify());
        Self { _subscription: subscription }
    }

    fn row(
        &self,
        field: Field,
        label: &'static str,
        hint: &'static str,
        checked: bool,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let t = tokens(cx);
        let row_id = format!("notify-row-{}", field.id());
        let switch_id = format!("notify-switch-{}", field.id());
        let row_selector = row_id.clone();
        let switch_selector = switch_id.clone();
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .when(disabled, |d| d.opacity(0.5))
            .child(div().text_color(t.text).child(label))
            .child(settings::note(hint, cx));
        let control = div()
            .flex_none()
            .debug_selector(move || switch_selector.clone())
            .child(
                Switch::new(SharedString::from(switch_id))
                    .checked(checked)
                    .disabled(disabled)
                    .accessibility_label(label)
                    .on_click(cx.listener(move |_, next: &bool, _, cx| {
                        cx.stop_propagation();
                        set_field(field, *next, cx);
                    })),
            );
        settings::list_row(cx)
            .id(SharedString::from(row_id))
            .debug_selector(move || row_selector.clone())
            .when(!disabled, |row| {
                row.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| set_field(field, !checked, cx)))
            })
            .child(text)
            .child(control)
    }
}

impl Render for NotifyPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = NotifySettings::load(cx);
        let heading = settings::heading(t!("Desktop notifications"), cx).mt_0();
        let note = settings::note(
            t!("Sent only while you aren't looking at the Baton window. Several in a short time are combined into one."),
            cx,
        )
        .mb(px(8.));
        let master = self.row(
            Field::Enabled,
            t!("Allow notifications"),
            t!("When off, nothing below sends a notification"),
            s.enabled,
            false,
            cx,
        );
        let kinds: Vec<_> = KINDS
            .into_iter()
            .map(|(field, label, hint)| self.row(field, baton_i18n::text(label), baton_i18n::text(hint), field.get(s), !s.enabled, cx))
            .collect();
        div().flex().flex_col().child(heading).child(note).child(master).children(kinds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_component::Root;
    use serde_json::json;
    use std::prelude::v1::test;

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).center();
        cx.simulate_click(place, Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn rows_and_switches_toggle_prefs_and_respect_master_switch(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let panel = cx.new(|cx| NotifyPanel::new(window, cx));
            Root::new(panel, window, cx)
        });
        cx.run_until_parked();

        // Clicking a row toggles its value.
        click("notify-row-turn", cx);
        assert_eq!(
            cx.update(|_, cx| NotifySettings::load(cx)),
            NotifySettings { turn: false, ..NotifySettings::default() }
        );
        // Clicking the switch directly toggles once (no double toggle via row click).
        click("notify-switch-turn", cx);
        assert_eq!(cx.update(|_, cx| NotifySettings::load(cx)), NotifySettings::default());

        click("notify-row-permission", cx);
        click("notify-switch-task", cx);
        click("notify-row-limit", cx);
        assert_eq!(
            cx.update(|_, cx| Prefs::get(crate::notify::PREF_KEY, cx)),
            json!({
                "enabled": true,
                "turn": true,
                "permission": false,
                "task": false,
                "limit": false,
            })
        );

        // Turning off the master switch disables the four kind rows.
        click("notify-switch-enabled", cx);
        assert!(!cx.update(|_, cx| NotifySettings::load(cx)).enabled);

        click("notify-row-permission", cx);
        click("notify-switch-permission", cx);
        click("notify-row-turn", cx);
        click("notify-switch-task", cx);
        click("notify-row-limit", cx);
        assert_eq!(
            cx.update(|_, cx| NotifySettings::load(cx)),
            NotifySettings { enabled: false, turn: true, permission: false, task: false, limit: false }
        );

        // Re-enabling preserves earlier per-kind choices and allows toggling again.
        click("notify-row-enabled", cx);
        click("notify-row-permission", cx);
        assert_eq!(
            cx.update(|_, cx| NotifySettings::load(cx)),
            NotifySettings { enabled: true, turn: true, permission: true, task: false, limit: false }
        );
    }
}
