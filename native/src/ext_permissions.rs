//! What an extension with code asks to be allowed, in words: the rows that the dialogs and the page of the
//! extension share, and the question before an install, an update or loading a folder.
//!
//! A new permission of [`Permissions`] needs one line in [`KINDS`].

use std::rc::Rc;

use baton_ext::permissions::Permissions;
use gpui::{prelude::*, *};
use gpui_component::{Icon, WindowExt as _};
use gpui_kit_assets::IconName;
use serde_json::{Map, Value};

use crate::{
    shell_menu::tip,
    theme::{MONO_FONT, text, tokens},
};

struct Kind {
    /// As in the manifest.
    id: &'static str,
    icon: IconName,
    words: &'static str,
    /// Drawn as a warning.
    risky: bool,
}

/// Every permission, in the order they are shown.
const KINDS: &[Kind] = &[
    Kind { id: "files.read", icon: IconName::FileText, words: "이 폴더의 파일을 읽어요", risky: false },
    Kind { id: "files.write", icon: IconName::FilePen, words: "이 폴더의 파일을 만들고 바꾸고 휴지통으로 보내요", risky: true },
    Kind { id: "git.read", icon: IconName::GitBranch, words: "Git 상태와 기록, 변경 내용을 읽어요", risky: false },
    Kind { id: "history.read", icon: IconName::Clock, words: "파일 수정 기록을 읽어요", risky: false },
    Kind { id: "editor.active", icon: IconName::Eye, words: "지금 보는 파일의 이름을 알아요", risky: false },
];

const ALL_FILES: &str = "모든 파일";
/// What "이 폴더" in the rows means. Said once wherever they are shown.
pub const EVERYWHERE: &str = "Baton에서 여는 모든 폴더에 적용돼요. 비밀번호 파일(.env 등)은 읽지 못해요.";
const LATER: &str = "나중에 확장 페이지에서 바꿀 수 있어요.";
/// How many paths a row shows, and how many letters of them; at least one path is shown in full.
const MAX_PATHS: usize = 4;
const MAX_LETTERS: usize = 160;

/// One permission of a request.
pub struct Row {
    pub id: String,
    icon: IconName,
    pub words: SharedString,
    pub risky: bool,
    paths: Vec<String>,
    /// The request with nothing but this in it.
    pub part: Permissions,
}

pub fn rows(permissions: &Permissions) -> Vec<Row> {
    let mut map = permissions.to_map();
    let known = KINDS.iter().filter_map(|kind| map.remove(kind.id).map(|value| (kind.id.to_owned(), Some(kind), value))).collect::<Vec<_>>();
    // One without a line above is still shown: nothing is agreed to unseen.
    let unknown = map.into_iter().map(|(id, value)| (id, None, value));
    let row = |(id, kind, value): (String, Option<&Kind>, Value)| {
        let paths = value.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let part = Permissions::read_granted(&Map::from_iter([(id.clone(), value)]));
        let (icon, risky) = kind.map_or((IconName::TriangleAlert, true), |kind| (kind.icon, kind.risky));
        let words = kind.map_or_else(|| id.clone().into(), |kind| kind.words.into());
        Row { id, icon, words, risky, paths, part }
    };
    known.into_iter().chain(unknown).map(row).collect()
}

/// `**`, also when it is written in another way.
fn is_everything(path: &str) -> bool {
    path.contains("**") && path.chars().all(|letter| matches!(letter, '*' | '/'))
}

/// The paths of a row as they are shown, and all of them if some are left out.
#[derive(Debug, PartialEq)]
enum Paths {
    None,
    All,
    Some { shown: String, more: usize },
}

fn paths(list: &[String]) -> Paths {
    if list.is_empty() {
        return Paths::None;
    }
    // Among others it must not get lost in "외 N개".
    if list.iter().any(|path| is_everything(path)) {
        return Paths::All;
    }
    let mut letters = 0;
    let fits = |path: &&String| {
        letters += path.chars().count();
        letters <= MAX_LETTERS
    };
    let count = list.iter().take(MAX_PATHS).take_while(fits).count().max(1);
    Paths::Some { shown: list[..count].join(", "), more: list.len() - count }
}

/// One row; `end` is what stands at its right side, `note` a line below. `prefix` tells the places apart.
pub fn row_view(prefix: &str, row: &Row, note: Option<&'static str>, end: Option<AnyElement>, cx: &App) -> Div {
    let t = tokens(cx);
    let color = if row.risky { t.warn } else { t.text };
    let small = || div().text_size(text(11.5)).text_color(t.text_2);
    let paths = match paths(&row.paths) {
        Paths::None => None,
        Paths::All => Some(small().child(ALL_FILES).into_any_element()),
        Paths::Some { shown, more } => {
            let selector = format!("{prefix}paths-{}", row.id);
            let all: SharedString = row.paths.join("\n").into();
            let line = small()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_wrap()
                .gap_x(px(6.))
                .child(div().min_w_0().max_w_full().font_family(MONO_FONT).child(shown))
                .when(more > 0, |line| line.child(div().flex_none().child(format!("외 {more}개"))).tooltip(tip(all)));
            Some(line.into_any_element())
        }
    };
    let selector = format!("{prefix}permission-{}", row.id);
    div()
        .debug_selector(move || selector.clone())
        .flex()
        .items_start()
        .gap(px(8.))
        .child(div().flex_none().h(text(18.)).flex().items_center().child(Icon::new(row.icon).size(px(14.)).text_color(if row.risky { t.warn } else { t.muted })))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(text(13.)).line_height(text(18.)).text_color(color).child(row.words.clone()))
                .children(paths)
                .children(note.map(|note| small().text_color(t.warn).child(note))),
        )
        .children(end.map(|end| div().flex_none().child(end)))
}

/// The rows without anything to change.
pub fn list(prefix: &str, permissions: &Permissions, cx: &App) -> Div {
    let rows = rows(permissions);
    div().flex().flex_col().gap(px(10.)).children(rows.iter().map(|row| row_view(prefix, row, None, None, cx)))
}

/// What is granted once `part` of the request was turned on or off. What isn't requested any more is forgotten, so
/// that it can't come back by itself.
pub fn switched(requested: &Permissions, granted: &Permissions, part: &Permissions, on: bool) -> Permissions {
    let granted = requested.allowed_by(granted);
    if on { granted.with(part) } else { granted.missing_from(part) }
}

/// A question that lists what an extension will be allowed.
pub struct Question {
    pub title: String,
    /// Said above the list.
    pub lines: Vec<String>,
    pub wanted: Permissions,
    pub ok: &'static str,
}

impl Question {
    /// Opens it. Nothing happens unless the user agrees.
    pub fn ask(self, on_ok: impl Fn(&mut Window, &mut App) + 'static, window: &mut Window, cx: &mut App) {
        let Self { title, mut lines, wanted, ok } = self;
        if !wanted.is_empty() {
            lines.extend([EVERYWHERE.to_owned(), LATER.to_owned()]);
        }
        let (title, words) = (SharedString::from(title), SharedString::from(lines.join("\n")));
        let on_ok = Rc::new(on_ok);
        // The caller may be inside something that draws the window's root.
        window.defer(cx, move |window, cx| {
            window.open_alert_dialog(cx, move |dialog, _, cx| {
                let on_ok = on_ok.clone();
                dialog
                    .centered()
                    .title(title.clone())
                    .description(words.clone())
                    .when(!wanted.is_empty(), |dialog| dialog.child(list("ask-", &wanted, cx)))
                    .confirm()
                    .ok_text(ok)
                    .cancel_text("취소")
                    .on_ok(move |_, window, cx| {
                        on_ok(window, cx);
                        true
                    })
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    fn list(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).to_owned()).collect()
    }

    /// Without `..`, so that a new permission has to be added here and then fails below until it has its words.
    fn every() -> Permissions {
        Permissions {
            files_read: list(&["**"]),
            files_write: list(&["TODO.md"]),
            git_read: true,
            history_read: true,
            editor_active: true,
        }
    }

    #[test]
    fn every_permission_has_words_and_the_rows_make_up_the_request() {
        let rows = rows(&every());
        assert_eq!(rows.iter().map(|row| &row.id[..]).collect::<Vec<_>>(), KINDS.iter().map(|kind| kind.id).collect::<Vec<_>>());
        assert_eq!(rows.iter().filter(|row| row.risky).map(|row| &row.id[..]).collect::<Vec<_>>(), ["files.write"]);
        assert_eq!(rows.iter().fold(Permissions::default(), |all, row| all.with(&row.part)), every());
        assert!(super::rows(&Permissions::default()).is_empty());
    }

    #[test]
    fn long_lists_are_cut_but_never_hide_that_it_is_everything() {
        assert_eq!(paths(&[]), Paths::None);
        assert_eq!(paths(&list(&["**"])), Paths::All);
        assert_eq!(paths(&list(&["a", "b", "c", "d", "e", "**/*"])), Paths::All);
        assert_eq!(paths(&list(&["**/*.rs", "docs/**"])), Paths::Some { shown: "**/*.rs, docs/**".into(), more: 0 });
        assert_eq!(paths(&list(&["a", "b", "c", "d", "e", "f"])), Paths::Some { shown: "a, b, c, d".into(), more: 2 });
        let long = "a".repeat(200);
        assert_eq!(paths(&[long.clone(), "b".into()]), Paths::Some { shown: long, more: 1 });
    }

    #[test]
    fn switching_changes_one_permission_and_forgets_what_is_no_longer_requested() {
        let requested = Permissions { files_read: list(&["*.rs", "*.md"]), git_read: true, ..Permissions::default() };
        let granted = Permissions { files_read: list(&["*.rs", "old/**"]), editor_active: true, ..Permissions::default() };
        let files = &rows(&requested)[0].part;
        let on = switched(&requested, &granted, files, true);
        assert_eq!(on, Permissions { files_read: list(&["*.rs", "*.md"]), ..Permissions::default() });
        assert!(switched(&requested, &granted, files, false).is_empty());
        assert_eq!(switched(&requested, &granted, &requested, true), requested);
    }
}
