//! The commands of the palette (`>` in the quick-open box), like those `App.tsx` registers.

use std::rc::Rc;

use baton_model::Session;
use gpui::{App, Context, Entity, SharedString, Window};
use serde_json::Value;

use crate::{
    about::REPO_URL,
    code::CodeEvent,
    code_edit::EditCommand,
    code_lsp::LanguageCommand,
    extension_dev, fuzzy,
    import_dialog,
    panes::Zone,
    prefs::Prefs,
    quick_open,
    run_commands,
    settings::{self, SettingsTab},
    shell_frame::{Frame, PanelTab, RunAction, ShowNotifications, SideView},
    shell_menu::Quit,
    shell_tabs::{FINISHED_TASKS, base_name},
    themes::{self, Mode},
};

const MAC: bool = cfg!(target_os = "macos");
/// The key in [`Prefs`] of the ids run last, the latest first.
pub const RECENT: &str = "recentCommands";
pub const MAX_RECENT: usize = 50;
const LIMIT: usize = 50;

type Run = Rc<dyn Fn(&Entity<Frame>, &mut Window, &mut App)>;

#[derive(Clone)]
pub struct Command {
    pub id: String,
    pub category: SharedString,
    pub title: String,
    /// Further words that find it.
    keywords: String,
    /// The label of its shortcut, or nothing.
    pub shortcut: &'static str,
    enabled: fn(&Frame, &App) -> bool,
    run: Run,
}

impl Command {
    /// `title` is English, marked with `mark!`: it is shown translated, and finds the command in either.
    fn new(
        id: impl Into<String>,
        category: impl Into<SharedString>,
        title: &'static str,
        run: impl Fn(&Entity<Frame>, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::named(id, category, baton_i18n::text(title), run).also(title)
    }

    /// One whose title is shown as it is.
    fn named(
        id: impl Into<String>,
        category: impl Into<SharedString>,
        title: impl Into<String>,
        run: impl Fn(&Entity<Frame>, &mut Window, &mut App) + 'static,
    ) -> Self {
        let (id, category, title) = (id.into(), category.into(), title.into());
        Self { id, category, title, keywords: String::new(), shortcut: "", enabled: |_, _| true, run: Rc::new(run) }
    }

    /// Further words that find it: these English ones and, for those marked with `mark!`, the translation's.
    fn words(self, words: &'static str) -> Self {
        let shown = baton_i18n::text(words);
        let command = self.also(words);
        if shown == words { command } else { command.also(shown) }
    }

    fn also(mut self, words: &str) -> Self {
        if !self.keywords.is_empty() {
            self.keywords.push(' ');
        }
        self.keywords.push_str(words);
        self
    }

    fn keys(self, mac: &'static str, other: &'static str) -> Self {
        Self { shortcut: if MAC { mac } else { other }, ..self }
    }

    fn when(self, enabled: fn(&Frame, &App) -> bool) -> Self {
        Self { enabled, ..self }
    }

    /// Runs it, unless that became impossible since it was listed, and remembers it.
    pub fn execute(&self, frame: &Entity<Frame>, window: &mut Window, cx: &mut App) {
        if !(self.enabled)(frame.read(cx), cx) {
            return;
        }
        let mut ids = recent(cx);
        ids.retain(|id| *id != self.id);
        ids.insert(0, self.id.clone());
        ids.truncate(MAX_RECENT);
        Prefs::set(RECENT, ids.into(), cx);
        (self.run)(frame, window, cx);
    }
}

fn recent(cx: &App) -> Vec<String> {
    let ids = Prefs::get(RECENT, cx);
    ids.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn active<'a>(frame: &Frame, cx: &'a App) -> Option<&'a Session> {
    frame.store.read(cx).state.session(frame.active_chat(cx)?)
}

fn has_folder(frame: &Frame, cx: &App) -> bool {
    frame.open_folder(cx).is_some()
}

/// A conversation is open that something was said in.
fn has_chat(frame: &Frame, cx: &App) -> bool {
    has_folder(frame, cx) && active(frame, cx).is_some_and(|session| !session.draft)
}

fn has_file(frame: &Frame, cx: &App) -> bool {
    frame.code.read(cx).front().is_some_and(|doc| doc.is_file())
}

fn has_doc(frame: &Frame, cx: &App) -> bool {
    frame.code.read(cx).front().is_some_and(|doc| !doc.is_virtual())
}

fn has_extensions(frame: &Frame, cx: &App) -> bool {
    frame.extensions.read(cx).connected()
}

fn can_run(frame: &Frame, cx: &App) -> bool {
    if has_file(frame, cx) {
        return true;
    }
    let Some(folder) = frame.open_folder(cx) else { return false };
    run_commands::load_folder(folder, cx).selected_command().is_some()
}

/// Every command, in the order of the React app; those it has only for its menu bar come last.
fn all(frame: &Frame, cx: &App) -> Vec<Command> {
    /// A command that is one of the window's actions.
    fn on_frame(
        id: &'static str,
        category: &'static str,
        title: &'static str,
        run: fn(&mut Frame, &mut Context<Frame>),
    ) -> Command {
        Command::new(id, category, title, move |frame, _, cx| frame.update(cx, run))
    }
    let in_editor = |id: &'static str, title: &'static str, event: CodeEvent| {
        let run = move |frame: &Entity<Frame>, _: &mut Window, cx: &mut App| {
            let code = frame.read(cx).code.clone();
            code.update(cx, |_, cx| cx.emit(event.clone()));
        };
        Command::new(id, t!("Editor"), title, run).when(has_file)
    };
    let setting = |id: &'static str, title: &'static str, tab: SettingsTab| {
        Command::new(id, t!("Settings"), title, move |frame, window, cx| settings::open(frame, tab, window, cx))
    };
    let appearance = |id: &'static str, title: &'static str, mode: Mode| {
        Command::new(id, t!("Appearance"), title, move |_, _, cx| themes::set_mode(mode, cx))
            .words(mark!("theme dark light mode system appearance"))
    };
    let box_with = |id: &'static str, category: &'static str, title: &'static str, start: &'static str| {
        Command::new(id, category, title, move |frame, window, cx| quick_open::open(frame, start, window, cx))
    };

    let mut commands = vec![
        on_frame("chat.new", t!("Chat"), mark!("New chat"), |frame, cx| frame.new_chat(None, cx))
            .words("new chat conversation")
            .keys("⌘N", "Ctrl+N"),
        box_with("chat.search", t!("Chat"), mark!("Search past chats"), "#")
            .words("search history conversation chat find #")
            .keys("⌘⇧H", "Ctrl+Shift+H"),
        on_frame("mode.agent", t!("Mode"), mark!("Switch to agent mode"), |frame, cx| switch_mode(frame, true, cx))
            .words("agent lead orchestra")
            .when(|frame, cx| frame.store.read(cx).other_mode(frame.window) == Some(true)),
        on_frame("mode.chat", t!("Mode"), mark!("Switch to chat mode"), |frame, cx| switch_mode(frame, false, cx))
            .words("chat normal")
            .when(|frame, cx| frame.store.read(cx).other_mode(frame.window) == Some(false)),
        setting("settings.open", mark!("Open settings"), SettingsTab::Accounts).words("settings preferences").keys("⌘,", "Ctrl+,"),
        setting("settings.accounts", mark!("Account settings"), SettingsTab::Accounts).words("accounts login profile"),
        setting("settings.teams", mark!("Team settings"), SettingsTab::Teams).words("teams roster"),
        setting("settings.agents", mark!("Agent settings"), SettingsTab::Agents).words("agents install cli"),
        setting("settings.notifications", mark!("Notification settings"), SettingsTab::Notify).words("notifications alert"),
        setting("settings.extensions", mark!("Extension settings"), SettingsTab::Extensions).words("extensions plugins languages"),
        setting("settings.appearance", mark!("Choose theme…"), SettingsTab::Look).words(mark!("theme appearance color")),
        setting("settings.mcp", mark!("MCP settings"), SettingsTab::Mcp).words("mcp servers tools"),
        setting("settings.migrate", mark!("Move chats"), SettingsTab::Move).words(mark!("migrate move path restore")),
        setting("settings.about", mark!("About"), SettingsTab::About).words("about version licenses"),
        Command::new("import.open", t!("Settings"), mark!("Import from the previous Baton…"), import_dialog::open)
            .words(mark!("import chats accounts teams")),
        on_frame("tab.closeFinishedTasks", t!("Tabs"), FINISHED_TASKS, Frame::close_finished_tasks)
            .words(mark!("close finished task subchat tabs"))
            .when(|frame, cx| {
                let state = &frame.store.read(cx).state;
                frame.open_folder(cx).is_some_and(|folder| frame.tabs.has_finished_tasks(folder, state))
            }),
        on_frame("tab.chat", t!("Tabs"), mark!("Go to chat tab"), Frame::show_chat).words("chat tab").when(has_folder),
        on_frame("tab.code", t!("Tabs"), mark!("Go to code tab"), Frame::focus_doc)
            .words("code editor tab")
            .when(|frame, cx| !frame.code.read(cx).docs().is_empty()),
        on_frame("tab.splitRight", t!("Tabs"), mark!("Split right"), |frame, cx| {
            frame.split_active(Zone::Right, cx);
        })
        .words(mark!("split right pane"))
        .when(|frame, _| frame.can_split_active(Zone::Right)),
        on_frame("tab.splitDown", t!("Tabs"), mark!("Split down"), |frame, cx| {
            frame.split_active(Zone::Bottom, cx);
        })
        .words(mark!("split down bottom pane"))
        .when(|frame, _| frame.can_split_active(Zone::Bottom)),
        on_frame("tab.terminal", t!("Tabs"), mark!("Go to Terminal tab"), |frame, cx| frame.open_panel(PanelTab::Terminal, cx))
            .words("terminal shell tab")
            .when(has_folder),
        on_frame("tab.activity", t!("Tabs"), mark!("Go to Activity tab"), |frame, cx| frame.open_panel(PanelTab::Activity, cx))
            .words("activity tools tab")
            .when(has_chat),
        on_frame("tab.logs", t!("Tabs"), mark!("Go to Log tab"), |frame, cx| frame.open_panel(PanelTab::Logs, cx))
            .words("logs output tab")
            .when(has_chat),
        on_frame("view.problems", t!("View"), mark!("Show Problems"), |frame, cx| frame.open_panel(PanelTab::Problems, cx))
            .words(mark!("problems errors warnings diagnostics"))
            .keys("⌘⇧M", "Ctrl+Shift+M")
            .when(has_folder),
        on_frame("view.files", t!("View"), mark!("Show Explorer"), |frame, cx| frame.go_to_side(SideView::Files, cx))
            .words("files explorer tree sidebar")
            .keys("⌘⇧E", "Ctrl+Shift+E")
            .when(has_folder),
        on_frame("view.search", t!("View"), mark!("Show Search"), |frame, cx| frame.go_to_side(SideView::Search, cx))
            .words("search find grep")
            .keys("⌘⇧F", "Ctrl+Shift+F")
            .when(has_folder),
        on_frame("view.git", t!("View"), mark!("Show Git"), |frame, cx| frame.go_to_side(SideView::Git, cx))
            .words("git source control scm diff")
            .keys("⌘⇧G", "Ctrl+Shift+G")
            .when(has_folder),
        on_frame("view.history", t!("View"), mark!("Show History"), |frame, cx| frame.go_to_side(SideView::History, cx))
            .words(mark!("history modified recent edits"))
            .when(has_folder),
        on_frame("view.extensions", t!("View"), mark!("Show Extensions"), |frame, cx| frame.go_to_side(SideView::Extensions, cx))
            .words(mark!("extensions plugins themes language server"))
            .keys("⌘⇧X", "Ctrl+Shift+X"),
        on_frame("view.notifications", t!("View"), mark!("Show notifications"), |_, cx| {
            cx.emit(ShowNotifications);
        })
        .words(mark!("notifications alerts bell inbox")),
        Command::new("extensions.create", t!("Extensions"), extension_dev::CREATE, extension_dev::open_create)
            .words(mark!("new extension create make plugin develop"))
            .when(has_extensions),
        Command::new("extensions.loadFolder", t!("Extensions"), extension_dev::LOAD, extension_dev::pick_and_load)
            .words(mark!("load unpacked extension folder develop plugin"))
            .when(has_extensions),
        on_frame("view.toggleSidebar", t!("View"), mark!("Toggle side bar"), Frame::toggle_side)
            .words(mark!("sidebar toggle"))
            .keys("⌘B", "Ctrl+B")
            .when(has_folder),
        on_frame("view.togglePanel", t!("View"), mark!("Toggle bottom panel"), Frame::toggle_panel)
            .words(mark!("panel bottom terminal"))
            .keys("⌘J", "Ctrl+J")
            .when(has_folder),
        on_frame("view.toggleChatBeside", t!("View"), mark!("Show chat beside"), Frame::toggle_chat_beside)
            .words(mark!("chat beside dock split"))
            .when(has_folder),
        on_frame("nav.back", t!("Go"), mark!("Go back"), |frame, cx| frame.step(true, cx))
            .words(mark!("back history"))
            .keys("⌃-", "Alt+←")
            .when(|frame, cx| frame.tabs.can_step(true, &frame.store.read(cx).state)),
        on_frame("nav.forward", t!("Go"), mark!("Go forward"), |frame, cx| frame.step(false, cx))
            .words(mark!("forward history"))
            .keys("⌃⇧-", "Alt+→")
            .when(|frame, cx| frame.tabs.can_step(false, &frame.store.read(cx).state)),
        box_with("center.files", t!("Go"), mark!("Go to file…"), "").words("file quick open").keys("⌘P", "Ctrl+P").when(has_folder),
        box_with("center.line", t!("Go"), mark!("Go to line…"), ":").words("line goto").when(has_file),
        box_with("center.symbol", t!("Go"), mark!("Go to symbol in file…"), "@")
            .words(mark!("symbol function outline goto @"))
            .keys("⌘⇧O", "Ctrl+Shift+O")
            .when(has_file),
        box_with("center.folderSymbol", t!("Go"), mark!("Search symbols in project…"), "%")
            .words(mark!("workspace symbol search function class %"))
            .keys("⌘T", "Ctrl+T")
            .when(has_folder),
        on_frame("workspace.add", t!("Workspace"), mark!("Open folder…"), Frame::pick_folder)
            .words("folder workspace open")
            .keys("⌘O", "Ctrl+O"),
    ];
    let state = &frame.store.read(cx).state;
    let folders = state.workspaces.iter().filter(|path| frame.open_folder(cx) != Some(path));
    commands.extend(folders.map(|path| {
        let title = t!("Switch folder: {name}", name = base_name(path));
        let folder = path.clone();
        let english = format!("Switch folder: {} folder workspace switch open {path}", base_name(path));
        Command::named(format!("workspace.open:{path}"), t!("Workspace"), title, move |frame, _, cx| {
            frame.update(cx, |frame, cx| frame.select_folder(folder.clone(), cx));
        })
        .also(&english)
    }));
    commands.extend([
        on_frame("session.cancel", t!("Chat"), mark!("Stop current response"), |frame, cx| {
            if let Some(key) = active(frame, cx).map(|session| session.key.clone()) {
                frame.store.update(cx, |store, cx| store.cancel(&key, cx));
            }
        })
        .words("stop cancel abort")
        .when(|frame, cx| active(frame, cx).is_some_and(|session| session.busy)),
        in_editor("editor.toggleBlame", mark!("Toggle blame"), CodeEvent::ToggleBlame).words("git blame blame gutter"),
        in_editor("editor.toggleWrap", mark!("Toggle word wrap"), CodeEvent::ToggleWrap)
            .words(mark!("soft word wrap line"))
            .keys("⌥Z", "Alt+Z"),
        in_editor("editor.save", mark!("Save"), CodeEvent::Save).words("save file").keys("⌘S", "Ctrl+S"),
        in_editor("editor.toggleComment", mark!("Toggle line comment"), CodeEvent::Edit(EditCommand::ToggleComment))
            .words(mark!("comment toggle line"))
            .keys("⌘/", "Ctrl+/"),
        in_editor("editor.selectNextOccurrence", mark!("Select next occurrence"), CodeEvent::Edit(EditCommand::SelectNextOccurrence))
            .words(mark!("select next occurrence word match"))
            .keys("⌘D", "Ctrl+D"),
        in_editor("editor.moveLinesUp", mark!("Move line up"), CodeEvent::Edit(EditCommand::MoveLinesUp))
            .words(mark!("move line up"))
            .keys("⌥↑", "Alt+↑"),
        in_editor("editor.moveLinesDown", mark!("Move line down"), CodeEvent::Edit(EditCommand::MoveLinesDown))
            .words(mark!("move line down"))
            .keys("⌥↓", "Alt+↓"),
        in_editor("editor.copyLinesUp", mark!("Copy line up"), CodeEvent::Edit(EditCommand::CopyLinesUp))
            .words(mark!("copy duplicate line up"))
            .keys("⇧⌥↑", "Shift+Alt+↑"),
        in_editor("editor.copyLinesDown", mark!("Copy line down"), CodeEvent::Edit(EditCommand::CopyLinesDown))
            .words(mark!("copy duplicate line down"))
            .keys("⇧⌥↓", "Shift+Alt+↓"),
        in_editor("editor.nextChange", mark!("Go to next change"), CodeEvent::NextChange)
            .words(mark!("next change diff hunk git"))
            .keys("⌥F5", "Alt+F5")
            .when(has_doc),
        in_editor("editor.prevChange", mark!("Go to previous change"), CodeEvent::PrevChange)
            .words(mark!("prev previous change diff hunk git"))
            .keys("⇧⌥F5", "Shift+Alt+F5")
            .when(has_doc),
        in_editor("editor.revertChange", mark!("Revert this change"), CodeEvent::RevertChange)
            .words(mark!("revert undo change hunk git")),
        in_editor("editor.nextProblem", mark!("Go to next problem"), CodeEvent::Language(LanguageCommand::NextProblem))
            .words(mark!("next problem error warning diagnostic"))
            .keys("F8", "F8"),
        in_editor("editor.prevProblem", mark!("Go to previous problem"), CodeEvent::Language(LanguageCommand::PrevProblem))
            .words(mark!("prev previous problem error warning diagnostic"))
            .keys("⇧F8", "Shift+F8"),
        in_editor("editor.definition", mark!("Go to definition"), CodeEvent::Language(LanguageCommand::Definition))
            .words(mark!("go to definition declaration"))
            .keys("F12", "F12"),
        in_editor("editor.references", mark!("Find references"), CodeEvent::Language(LanguageCommand::References))
            .words(mark!("find references usages"))
            .keys("⇧F12", "Shift+F12"),
        in_editor("editor.rename", mark!("Rename…"), CodeEvent::Language(LanguageCommand::Rename))
            .words(mark!("rename symbol refactor"))
            .keys("F2", "F2"),
        in_editor("editor.format", mark!("Format document"), CodeEvent::Language(LanguageCommand::Format))
            .words(mark!("format document prettier rustfmt"))
            .keys("⇧⌥F", "Shift+Alt+F"),
        in_editor("editor.complete", mark!("Trigger completion"), CodeEvent::Language(LanguageCommand::Complete))
            .words(mark!("suggest completion autocomplete intellisense"))
            .keys("⌃Space", "Ctrl+Space"),
        in_editor("editor.restartServers", mark!("Restart language server"), CodeEvent::Language(LanguageCommand::Restart))
            .words(mark!("restart language server lsp")),
        in_editor("editor.sendToChat", mark!("Send selection to chat"), CodeEvent::SendSelectionToChat)
            .words(mark!("send selection chat composer code"))
            .keys("⌘L", "Ctrl+L"),
        Command::new("run.execute", t!("Run"), mark!("Run"), |frame, _, cx| {
            frame.update(cx, |_, cx| cx.emit(RunAction::Run));
        })
        .words(mark!("run execute start play file command"))
        .keys("⌃F5", "Ctrl+F5")
        .when(can_run),
        Command::new("run.manage", t!("Run"), mark!("Manage run commands…"), |frame, _, cx| {
            frame.update(cx, |_, cx| cx.emit(RunAction::Manage));
        })
        .words(mark!("run command manage edit configure"))
        .when(has_folder),
        appearance("appearance.light", mark!("Appearance: light"), Mode::Light),
        appearance("appearance.dark", mark!("Appearance: dark"), Mode::Dark),
        appearance("appearance.system", mark!("Appearance: system"), Mode::System),
        Command::new("window.new", tc!("command category", "Window"), mark!("New window"), |_, _, cx| {
            crate::windows::open(None, cx);
        })
        .words(mark!("new window"))
        .keys("⌘⇧N", "Ctrl+Shift+N"),
        Command::new("window.close", tc!("command category", "Window"), mark!("Close window"), |_, _, cx| cx.dispatch_action(&Quit))
            .words("close window quit")
            .keys("", "Alt+F4")
            // Like the React app, which has it for the menu bar in the window.
            .when(|_, _| !MAC),
        on_frame("help.checkUpdate", t!("Help"), mark!("Check for updates"), |frame, cx| {
            frame.updates.update(cx, |updates, cx| updates.check(true, cx));
        })
        .words("update version"),
        Command::new("help.checkAgentUpdates", t!("Help"), mark!("Check for agent updates"), |frame, window, cx| {
            let updates = frame.read(cx).agent_updates.clone();
            updates.update(cx, |updates, cx| updates.check(true, cx));
            settings::open(frame, SettingsTab::Agents, window, cx);
        })
        .words(mark!("agent update version check")),
        Command::new("help.github", t!("Help"), mark!("GitHub page"), |_, _, cx| cx.open_url(REPO_URL)).words("github repository help"),
    ]);
    for entry in frame.ext_host.read(cx).commands() {
        let ext_id = entry.ext_id.clone();
        let cmd_id = entry.spec.id.clone();
        let id = format!("ext:{ext_id}/{cmd_id}");
        let keywords = format!("{} {} {}", entry.ext_name, ext_id, cmd_id);
        commands.push(
            Command::named(id, entry.ext_name, entry.spec.title, move |frame, _, cx| {
                let host = frame.read(cx).ext_host.clone();
                let (ext_id, cmd_id) = (ext_id.clone(), cmd_id.clone());
                host.update(cx, |host, cx| {
                    host.run_command(&ext_id, &cmd_id, Value::Null, true, cx).detach();
                });
            })
            .also(&keywords),
        );
    }
    commands
}

fn switch_mode(frame: &mut Frame, lead: bool, cx: &mut Context<Frame>) {
    let key = frame.active_chat(cx).map(str::to_owned);
    frame.store.update(cx, |store, cx| {
        store.change_mode(key.as_deref(), Some(lead), None, cx);
    });
}

/// The commands that can run now and match the query, with the matched characters of their titles.
/// Of equally good ones, those used last come first.
pub fn find(frame: &Entity<Frame>, query: &str, cx: &App) -> Vec<(Command, Vec<usize>)> {
    let frame = frame.read(cx);
    let mut commands = all(frame, cx);
    commands.retain(|command| (command.enabled)(frame, cx));
    let recent = recent(cx);
    commands.sort_by_key(|command| recent.iter().position(|id| *id == command.id).unwrap_or(usize::MAX));
    let more: Vec<_> = commands.iter().map(|c| format!("{} {} {}", c.category, c.title, c.keywords)).collect();
    let texts = commands.iter().zip(&more).map(|(command, more)| (command.title.as_str(), more.as_str()));
    let ranked = fuzzy::rank_with(query, texts, LIMIT);
    ranked.into_iter().map(|ranked| (commands[ranked.index].clone(), ranked.indices)).collect()
}
