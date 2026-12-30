//! Installing agents, whether they run, their versions/runtime choice and config file: a tab of the settings.

use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
    time::Duration,
};

use baton_bridge::{Admin, AgentRuntime, AgentVersion};
use baton_model::{AgentInfo, AgentStatus};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    spinner::Spinner,
};
use gpui_kit_assets::IconName;

use crate::{
    agent_updates::uses_baton_copy,
    settings,
    shell_frame::Frame,
    shell_menu::tip,
    store::StoreEvent,
    store_api::Reply,
    theme::{MONO_FONT, Tokens, text, tokens},
};

const NODE_PROGRAMS: &[&str] = &["node", "npm", "npx"];
const NODE_DOWNLOAD_URL: &str = "https://nodejs.org/en/download";
const COPY_RESET_DELAY: Duration = Duration::from_millis(1200);

/// What the panel needs from the backend; faked in its tests.
pub trait AgentsApi {
    fn refresh_agents(&self) -> Reply<Result<(), String>>;
    /// Installs an unmanaged agent (Antigravity) in a terminal.
    fn install_agent(&self, agent_id: String) -> Reply<Result<(), String>>;
    fn stop_agent(&self, agent_id: String) -> Reply<Result<(), String>>;
    fn config_path(&self) -> String;
}

impl AgentsApi for Admin {
    fn refresh_agents(&self) -> Reply<Result<(), String>> {
        let reply = Admin::refresh_agents(self);
        Box::pin(async move { reply.await.map(drop) })
    }

    fn install_agent(&self, agent_id: String) -> Reply<Result<(), String>> {
        Box::pin(Admin::install_agent(self, agent_id))
    }

    fn stop_agent(&self, agent_id: String) -> Reply<Result<(), String>> {
        Box::pin(Admin::stop_agent(self, agent_id))
    }

    fn config_path(&self) -> String {
        Admin::agents_config_path(self)
    }
}

fn status_label(status: AgentStatus) -> &'static str {
    match status {
        AgentStatus::Idle => t!("Idle"),
        AgentStatus::Starting => t!("Starting"),
        AgentStatus::Ready => t!("Connected"),
        AgentStatus::Exited => t!("Exited"),
        AgentStatus::Error => t!("Error"),
    }
}

fn version_summary(v: &AgentVersion) -> String {
    match v.runtime {
        AgentRuntime::Baton => match &v.version {
            Some(ver) => t!("Baton's copy · {ver}", ver),
            // Until Baton has its own, `dsh` and `opencode` run the installed one.
            None => match &v.system {
                Some(sys) if !matches!(v.agent_id.as_str(), "claude" | "codex") => match &sys.version {
                    Some(ver) => t!("Using the one installed on this computer for now · {ver}", ver),
                    None => t!("Using the one installed on this computer for now").to_owned(),
                },
                _ => t!("Not downloaded yet").to_owned(),
            },
        },
        AgentRuntime::System => {
            let system = match &v.system {
                Some(sys) => match &sys.version {
                    Some(ver) => t!("Installed on this computer · {ver} · {path}", ver, path = sys.path),
                    None => t!("Installed on this computer · {path}", path = sys.path),
                },
                None => t!("Installed on this computer · not found").to_owned(),
            };
            if matches!(v.agent_id.as_str(), "claude" | "codex")
                && let Some(adapter) = &v.version
            {
                t!("Adapter {adapter} · {system}", adapter, system)
            } else {
                system
            }
        }
    }
}

fn is_web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

pub struct AgentsPanel {
    frame: Entity<Frame>,
    /// `None` in the demo.
    api: Option<Rc<dyn AgentsApi>>,
    refreshing: bool,
    install_error: Option<String>,
    /// Unmanaged agents whose terminal install command is currently launching.
    installing: HashSet<String>,
    stopping: HashSet<String>,
    config_path: String,
    copied: bool,
    copy_task: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl AgentsPanel {
    pub fn new(frame: Entity<Frame>, api: Option<Rc<dyn AgentsApi>>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        let config_path = api.as_ref().map(|api| api.config_path()).unwrap_or_default();
        let store = frame.read(cx).store.clone();
        let agent_updates = frame.read(cx).agent_updates.clone();
        let store_sub = cx.subscribe(&store, |_, _, event: &StoreEvent, cx| {
            let StoreEvent::Changed(changes) = event;
            if changes.agents_changed {
                cx.notify();
            }
        });
        let updates_sub = cx.observe(&agent_updates, |_, _, cx| cx.notify());
        Self {
            frame,
            api,
            refreshing: false,
            install_error: None,
            installing: HashSet::new(),
            stopping: HashSet::new(),
            config_path,
            copied: false,
            copy_task: None,
            _subscriptions: [store_sub, updates_sub],
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        self.install_error = None;
        cx.notify();
        let reply = api.refresh_agents();
        let store = self.frame.read(cx).store.downgrade();
        let agent_updates = self.frame.read(cx).agent_updates.downgrade();
        // The app reads its list again even if the settings were closed meanwhile.
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            store.update(cx, |store, cx| store.reload_agents(cx)).ok();
            agent_updates.update(cx, |au, cx| au.refresh_versions(cx)).ok();
            this.update(cx, |this, cx| {
                this.refreshing = false;
                this.install_error = result.err();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install_unmanaged(&mut self, agent_id: String, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if !self.installing.insert(agent_id.clone()) {
            return;
        }
        self.install_error = None;
        cx.notify();
        let reply = api.install_agent(agent_id.clone());
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            this.update(cx, |this, cx| {
                this.installing.remove(&agent_id);
                if let Err(error) = result {
                    this.install_error = Some(error);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stop(&mut self, agent_id: String, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if !self.stopping.insert(agent_id.clone()) {
            return;
        }
        cx.notify();
        let reply = api.stop_agent(agent_id.clone());
        let store = self.frame.read(cx).store.downgrade();
        cx.spawn(async move |this, cx| {
            // Fails only while the app is quitting.
            let _ = reply.await;
            store.update(cx, |store, cx| store.reload_agents(cx)).ok();
            this.update(cx, |this, cx| {
                this.stopping.remove(&agent_id);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy_config_path(&mut self, cx: &mut Context<Self>) {
        if self.config_path.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.config_path.clone()));
        self.copied = true;
        cx.notify();
        self.copy_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPY_RESET_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                this.copy_task = None;
                cx.notify();
            });
        }));
    }

    fn status_dot(color: Rgba) -> Div {
        div().flex_none().size(px(8.)).rounded(px(4.)).bg(color)
    }

    fn install_section(&self, agents: &[AgentInfo], t: &Tokens, cx: &mut Context<Self>) -> Div {
        let updates_entity = self.frame.read(cx).agent_updates.clone();
        let updates_connected = updates_entity.read(cx).connected();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .mb(px(8.))
            .child(div().text_size(text(13.)).font_weight(FontWeight::MEDIUM).text_color(t.muted).child(t!("Agents")))
            .child(
                Button::new("agents-refresh")
                    .debug_selector(|| "agents-refresh".into())
                    .small()
                    .icon(IconName::RefreshCw)
                    .label(if self.refreshing { t!("Checking…") } else { t!("Check again") })
                    .tooltip(t!("Click after installing"))
                    .loading(self.refreshing)
                    .disabled(self.api.is_none() || self.refreshing)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            );
        let rows = agents.iter().map(|agent| {
            let managed = agent.install.as_ref().is_some_and(|i| i.managed);
            let missing = agent.install.as_ref().map_or(&[][..], |i| i.missing.as_slice());
            let needs_node = missing.iter().any(|m| NODE_PROGRAMS.contains(&m.as_str()));
            let (downloading, row_error) = {
                let au = updates_entity.read(cx);
                let busy = managed && (au.installing(&agent.id).is_some() || au.is_user_installing(&agent.id));
                let err = (managed && !agent.installed).then(|| au.error(&agent.id).map(str::to_owned)).flatten();
                (busy, err)
            };
            let subtitle = if agent.installed {
                t!("Installed").to_owned()
            } else if downloading {
                t!("Downloading…").to_owned()
            } else if needs_node {
                t!("Needs Node.js first").to_owned()
            } else if !missing.is_empty() {
                t!("Install first: {programs}", programs = missing.join(", "))
            } else if managed {
                t!("Not installed").to_owned()
            } else {
                agent
                    .install
                    .as_ref()
                    .map(|i| i.note.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(t!("Not installed"))
                    .to_owned()
            };
            let command = (!agent.installed && !managed && missing.is_empty())
                .then(|| agent.install.as_ref()?.command.clone())
                .flatten();
            let actions = (!agent.installed).then(|| agent.install.clone()).flatten().map(|install| {
                let primary = if needs_node {
                    Some(
                        Button::new(SharedString::from(format!("agents-node-{}", agent.id)))
                            .small()
                            .icon(IconName::ExternalLink)
                            .label(t!("Get Node.js"))
                            .on_click(|_, _, cx| cx.open_url(NODE_DOWNLOAD_URL)),
                    )
                } else if managed && missing.is_empty() {
                    let aid = agent.id.clone();
                    let sel = format!("agents-install-{}", agent.id);
                    let target = updates_entity.clone();
                    Some(
                        Button::new(SharedString::from(format!("agents-install-{}", agent.id)))
                            .debug_selector(move || sel.clone())
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .label(t!("Install"))
                            .tooltip(t!("Baton downloads it into its own folder"))
                            .loading(downloading)
                            .disabled(!updates_connected || downloading)
                            .on_click(move |_, _, cx| target.update(cx, |au, cx| au.install(&aid, cx))),
                    )
                } else if !managed && install.command.is_some() && missing.is_empty() {
                    let aid = agent.id.clone();
                    let busy = self.installing.contains(&agent.id);
                    let sel = format!("agents-install-{}", agent.id);
                    Some(
                        Button::new(SharedString::from(format!("agents-install-{}", agent.id)))
                            .debug_selector(move || sel.clone())
                            .primary()
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .label(t!("Install"))
                            .tooltip(t!("Run this command in a terminal"))
                            .loading(busy)
                            .disabled(self.api.is_none() || busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.install_unmanaged(aid.clone(), cx))),
                    )
                } else {
                    None
                };
                let guide = is_web_url(&install.url).then(|| {
                    let url = install.url.clone();
                    Button::new(SharedString::from(format!("agents-guide-{}", agent.id)))
                        .ghost()
                        .small()
                        .icon(IconName::ExternalLink)
                        .tooltip(t!("Installation guide"))
                        .on_click(move |_, _, cx| cx.open_url(&url))
                });
                div().flex().flex_none().items_center().gap(px(4.)).children(primary).children(guide)
            });
            let error_sel = format!("agents-install-error-{}", agent.id);
            div()
                .flex()
                .flex_col()
                .child(
                    settings::list_row(cx)
                        .child(Self::status_dot(if agent.installed { t.ok } else { t.border }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_color(t.text).truncate().child(agent.name.clone()))
                                .child(div().text_size(text(12.5)).text_color(t.muted).child(subtitle))
                                .children(command.map(|cmd| {
                                    div()
                                        .mt(px(4.))
                                        .px(px(6.))
                                        .py(px(3.))
                                        .rounded(px(6.))
                                        .bg(t.surface_2)
                                        .font_family(MONO_FONT)
                                        .text_size(text(11.5))
                                        .text_color(t.text_2)
                                        .child(cmd)
                                })),
                        )
                        .children(actions),
                )
                .children(row_error.map(|msg| {
                    div()
                        .debug_selector(move || error_sel.clone())
                        .mt(px(2.))
                        .mb(px(4.))
                        .text_size(text(12.5))
                        .text_color(t.danger)
                        .child(msg)
                }))
        });
        div()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex().flex_col().children(rows))
            .child(
                settings::note(
                    t!("Agents are downloaded into Baton's own folder and need Node.js. Antigravity is installed with its official command in a terminal; click “Check again” when it finishes."),
                    cx,
                )
                .mt(px(8.)),
            )
            .children(
                self.install_error
                    .clone()
                    .map(|msg| div().mt(px(4.)).text_size(text(12.5)).text_color(t.danger).child(msg)),
            )
    }

    fn running_section(
        &self,
        installed: &[AgentInfo],
        status_map: &BTreeMap<String, baton_model::AgentStatusEntry>,
        t: &Tokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = installed.iter().map(|agent| {
            let entry = status_map.get(&agent.id);
            let status = entry.map(|e| e.status).unwrap_or(if agent.running {
                AgentStatus::Ready
            } else {
                AgentStatus::Idle
            });
            let dot_color = match status {
                AgentStatus::Ready => t.ok,
                AgentStatus::Starting => t.warn,
                AgentStatus::Error => t.danger,
                AgentStatus::Idle | AgentStatus::Exited => t.border,
            };
            let mut detail = status_label(status).to_owned();
            if let Some(msg) = entry.and_then(|e| e.message.as_deref()).filter(|m| !m.is_empty()) {
                detail += &format!(" · {msg}");
            }
            let stop = (status == AgentStatus::Ready).then(|| {
                let aid = agent.id.clone();
                let busy = self.stopping.contains(&agent.id);
                let sel = format!("agents-stop-{}", agent.id);
                Button::new(SharedString::from(format!("agents-stop-{}", agent.id)))
                    .debug_selector(move || sel.clone())
                    .small()
                    .label(t!("Stop"))
                    .loading(busy)
                    .disabled(self.api.is_none() || busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.stop(aid.clone(), cx)))
            });
            settings::list_row(cx)
                .child(Self::status_dot(dot_color))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_color(t.text).truncate().child(agent.name.clone()))
                        .child(div().text_size(text(12.5)).text_color(t.muted).truncate().child(detail)),
                )
                .children(stop)
        });
        div()
            .flex()
            .flex_col()
            .child(settings::heading(t!("Status"), cx))
            .child(div().flex().flex_col().children(rows))
    }

    fn versions_section(&self, t: &Tokens, cx: &mut Context<Self>) -> Option<Div> {
        let updates_entity = self.frame.read(cx).agent_updates.clone();
        let au = updates_entity.read(cx);
        // Claude Code and Codex count as installed before anything is downloaded; the others have their
        // "Install" button in the list below until then.
        let agents = &self.frame.read(cx).store.read(cx).state.agents;
        let is_installed = |id: &str| agents.iter().any(|a| a.id == id && a.installed);
        let installed: Vec<AgentVersion> = au
            .versions()
            .iter()
            .filter(|v| v.version.is_some() || v.system.is_some() || is_installed(&v.agent_id))
            .cloned()
            .collect();
        if installed.is_empty() {
            return None;
        }
        let connected = au.connected();
        let checking = au.checking_by_user();
        let checked = au.checked();
        let check_error = au.check_error().map(str::to_owned);

        let check_target = updates_entity.clone();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .mb(px(8.))
            .child(div().text_size(text(13.)).font_weight(FontWeight::MEDIUM).text_color(t.muted).child(t!("Versions")))
            .child(
                Button::new("agents-check-updates")
                    .debug_selector(|| "agents-check-updates".into())
                    .small()
                    .icon(IconName::RefreshCw)
                    .label(if checking { t!("Checking…") } else { t!("Check for updates") })
                    .loading(checking)
                    .disabled(!connected || checking)
                    .on_click(move |_, _, cx| check_target.update(cx, |au, cx| au.check(true, cx))),
            );

        let rows: Vec<Div> = installed
            .into_iter()
            .map(|v| {
                let busy = au.installing(&v.agent_id).is_some()
                    || au.is_updating(&v.agent_id)
                    || au.is_user_installing(&v.agent_id);
                let offer = au.available(&v.agent_id).and_then(|u| u.latest.clone());
                let old_running = au.is_old_running(&v.agent_id);
                let saving_runtime = au.is_saving_runtime(&v.agent_id);
                let error = au.error(&v.agent_id).map(str::to_owned);
                let show_checkbox = v.system.is_some() || v.runtime == AgentRuntime::System;
                let summary = version_summary(&v);

                let right: Option<AnyElement> = if busy {
                    let sel = format!("version-installing-{}", v.agent_id);
                    Some(
                        div()
                            .debug_selector(move || sel.clone())
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .text_size(text(12.5))
                            .text_color(t.muted)
                            .child(Spinner::new().small())
                            .child(t!("Downloading…"))
                            .into_any_element(),
                    )
                } else if let Some(latest) = offer {
                    let sel = format!("version-update-{}", v.agent_id);
                    let aid = v.agent_id.clone();
                    let target = updates_entity.clone();
                    Some(
                        Button::new(SharedString::from(format!("version-update-{}", v.agent_id)))
                            .debug_selector(move || sel.clone())
                            .primary()
                            .small()
                            .label(t!("Update to {latest}", latest))
                            .disabled(!connected)
                            .on_click(move |_, _, cx| target.update(cx, |au, cx| au.update(&aid, cx)))
                            .into_any_element(),
                    )
                } else if v.version.is_none() && uses_baton_copy(&v.agent_id, v.runtime) {
                    let sel = format!("version-download-{}", v.agent_id);
                    let aid = v.agent_id.clone();
                    let target = updates_entity.clone();
                    Some(
                        Button::new(SharedString::from(format!("version-download-{}", v.agent_id)))
                            .debug_selector(move || sel.clone())
                            .small()
                            .icon(Icon::new(IconName::Download))
                            .label(t!("Download"))
                            .tooltip(t!("Baton downloads it into its own folder"))
                            .disabled(!connected)
                            .on_click(move |_, _, cx| target.update(cx, |au, cx| au.install(&aid, cx)))
                            .into_any_element(),
                    )
                } else if checked && v.version.is_some() && uses_baton_copy(&v.agent_id, v.runtime) {
                    let sel = format!("version-up-to-date-{}", v.agent_id);
                    Some(
                        div()
                            .debug_selector(move || sel.clone())
                            .flex_none()
                            .text_size(text(12.5))
                            .text_color(t.muted)
                            .child(t!("Up to date"))
                            .into_any_element(),
                    )
                } else {
                    None
                };

                let checkbox = show_checkbox.then(|| {
                    let sel = format!("version-runtime-{}", v.agent_id);
                    let aid = v.agent_id.clone();
                    let target = updates_entity.clone();
                    Checkbox::new(SharedString::from(format!("version-runtime-{}", v.agent_id)))
                        .debug_selector(move || sel.clone())
                        .checked(v.runtime == AgentRuntime::System)
                        .disabled(!connected || saving_runtime)
                        .label(t!("Use the one installed on this computer"))
                        .on_change(move |checked: &bool, _, cx| {
                            let next = if *checked { AgentRuntime::System } else { AgentRuntime::Baton };
                            target.update(cx, |au, cx| au.set_runtime(&aid, next, cx));
                        })
                });
                let err_sel = format!("version-error-{}", v.agent_id);

                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(12.))
                    .py(px(10.))
                    .mb(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border)
                    .bg(t.surface)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_color(t.text).truncate().child(v.name.clone()))
                                    .child(div().text_size(text(12.5)).text_color(t.muted).truncate().child(summary)),
                            )
                            .children(right),
                    )
                    .children(old_running.then(|| {
                        settings::note(
                            t!("The running agent keeps using the old version until it is stopped or Baton restarts."),
                            cx,
                        )
                    }))
                    .children(checkbox)
                    .children(error.map(|msg| {
                        div()
                            .debug_selector(move || err_sel.clone())
                            .text_size(text(12.5))
                            .text_color(t.danger)
                            .child(msg)
                    }))
            })
            .collect();

        Some(
            div()
                .flex()
                .flex_col()
                .child(header)
                .child(div().flex().flex_col().children(rows))
                .children(check_error.map(|msg| {
                    div()
                        .debug_selector(|| "agents-check-error".into())
                        .mt(px(4.))
                        .text_size(text(12.5))
                        .text_color(t.danger)
                        .child(msg)
                }))
                .child(
                    settings::note(
                        t!("Changes apply the next time the agent starts. Idle agents are stopped right away; busy ones keep running until stopped or Baton restarts."),
                        cx,
                    )
                    .mt(px(4.)),
                ),
        )
    }

    fn config_section(&self, t: &Tokens, cx: &mut Context<Self>) -> Div {
        let path_text = self.config_path.clone();
        let copy_icon = if self.copied { IconName::Check } else { IconName::Copy };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(settings::heading(t!("Agent config file"), cx))
            .child(settings::note(t!("Change the run command, arguments, environment variables, and session defaults here. Restart the app after editing."), cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pl(px(10.))
                    .pr(px(6.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(t.surface_2)
                    .child(
                        div()
                            .id("agents-config-path")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(MONO_FONT)
                            .text_size(text(12.))
                            .text_color(t.text)
                            .tooltip(tip(path_text.clone()))
                            .child(path_text),
                    )
                    .child(
                        Button::new("agents-copy-path")
                            .debug_selector(|| "agents-copy-path".into())
                            .ghost()
                            .small()
                            .icon(copy_icon)
                            .tooltip(t!("Copy path"))
                            .disabled(self.config_path.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.copy_config_path(cx))),
                    ),
            )
    }
}

impl Render for AgentsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens(cx);
        let (agents, status_map) = {
            let state = &self.frame.read(cx).store.read(cx).state;
            (state.agents.clone(), state.status.clone())
        };
        let installed: Vec<AgentInfo> = agents.iter().filter(|a| a.installed).cloned().collect();
        let versions = self.versions_section(&t, cx);
        let has_versions = versions.is_some();
        div()
            .flex()
            .flex_col()
            .pb(px(4.))
            // First: here is what an update notice leads to.
            .children(versions)
            .child(self.install_section(&agents, &t, cx).when(has_versions, |d| d.mt(px(18.))))
            .child(self.running_section(&installed, &status_map, &t, cx))
            .child(self.config_section(&t, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, prelude::v1::test};

    use baton_bridge::{AgentRuntime, AgentUpdate, AgentVersion, SystemAgent, UpdateOutcome};
    use baton_model::Action;
    use gpui_component::{Root, WindowExt as _};
    use serde_json::json;

    use super::*;
    use crate::{
        agent_updates::AgentUpdatesApi,
        shell_saved::Saved,
        store::tests::{FakeApi, Later, fake, open as open_store},
    };

    /// Calls with their arguments, and the answers still to be given.
    type Calls<A, T> = RefCell<Vec<(A, Later<Result<T, String>>)>>;

    struct FakeAgentsApi {
        config: String,
        refreshes: RefCell<Vec<Later<Result<(), String>>>>,
        installs: Calls<String, ()>,
        stops: Calls<String, ()>,
    }

    impl FakeAgentsApi {
        fn new() -> Self {
            Self {
                config: "/tmp/test/agents.json".into(),
                refreshes: Default::default(),
                installs: Default::default(),
                stops: Default::default(),
            }
        }
    }

    impl AgentsApi for FakeAgentsApi {
        fn refresh_agents(&self) -> Reply<Result<(), String>> {
            let r = Later::new();
            self.refreshes.borrow_mut().push(r.clone());
            Box::pin(r)
        }
        fn install_agent(&self, agent_id: String) -> Reply<Result<(), String>> {
            let r = Later::new();
            self.installs.borrow_mut().push((agent_id, r.clone()));
            Box::pin(r)
        }
        fn stop_agent(&self, agent_id: String) -> Reply<Result<(), String>> {
            let r = Later::new();
            self.stops.borrow_mut().push((agent_id, r.clone()));
            Box::pin(r)
        }
        fn config_path(&self) -> String {
            self.config.clone()
        }
    }

    type Replies<T> = RefCell<Vec<Later<Result<T, String>>>>;

    #[derive(Default)]
    struct FakeUpdatesApi {
        versions: Replies<Vec<AgentVersion>>,
        checks: Replies<Vec<AgentUpdate>>,
        updates: Calls<(String, String), UpdateOutcome>,
        runtimes: Calls<(String, AgentRuntime), ()>,
        installs: Calls<String, ()>,
    }

    impl AgentUpdatesApi for FakeUpdatesApi {
        fn versions(&self) -> Reply<Result<Vec<AgentVersion>, String>> {
            let r = Later::new();
            self.versions.borrow_mut().push(r.clone());
            Box::pin(r)
        }
        fn check(&self) -> Reply<Result<Vec<AgentUpdate>, String>> {
            let r = Later::new();
            self.checks.borrow_mut().push(r.clone());
            Box::pin(r)
        }
        fn update(&self, agent_id: String, version: String) -> Reply<Result<UpdateOutcome, String>> {
            let r = Later::new();
            self.updates.borrow_mut().push(((agent_id, version), r.clone()));
            Box::pin(r)
        }
        fn set_runtime(&self, agent_id: String, runtime: AgentRuntime) -> Reply<Result<(), String>> {
            let r = Later::new();
            self.runtimes.borrow_mut().push(((agent_id, runtime), r.clone()));
            Box::pin(r)
        }
        fn install(&self, agent_id: String) -> Reply<Result<(), String>> {
            let r = Later::new();
            self.installs.borrow_mut().push((agent_id, r.clone()));
            Box::pin(r)
        }
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let place = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not drawn")).center();
        cx.simulate_click(place, Modifiers::default());
        cx.run_until_parked();
    }

    fn setup(
        cx: &mut TestAppContext,
    ) -> (Rc<FakeApi>, Rc<FakeAgentsApi>, Rc<FakeUpdatesApi>, Entity<Frame>, &mut VisualTestContext) {
        cx.update(gpui_component::init);
        let store_api = fake();
        *store_api.agents.borrow_mut() = vec![
            serde_json::from_value(json!({
                "id": "claude",
                "name": "Claude Code",
                "installed": true,
                "running": true,
                "install": { "url": "https://nodejs.org", "note": "", "missing": [], "managed": true }
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "dsh",
                "name": "DeepSeek (dsh)",
                "installed": false,
                "install": { "command": "npm i -g @deepseek-ai/dsh", "url": "https://example.com/dsh", "note": "", "missing": [], "managed": true }
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "antigravity",
                "name": "Antigravity",
                "installed": false,
                "install": { "command": "curl -fsSL https://example.com/install.sh | bash", "url": "https://example.com/agy", "note": "", "missing": [], "managed": false }
            }))
            .unwrap(),
        ];
        let store = open_store(&store_api, None, cx);
        store.update(cx, |s, cx| {
            s.apply(Action::AgentStatus { agent_id: "claude".into(), status: AgentStatus::Ready, message: None }, cx);
        });
        let frame = cx.new(|cx| Frame::new(store, Saved::default(), None, cx));
        let updates_api = Rc::new(FakeUpdatesApi::default());
        frame.read_with(cx, |f, _| f.agent_updates.clone()).update(cx, |au, cx| au.connect(updates_api.clone(), cx));
        let api = Rc::new(FakeAgentsApi::new());
        let (panel_frame, panel_api) = (frame.clone(), api.clone());
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        cx.update(|window, cx| {
            let panel = cx.new(|cx| AgentsPanel::new(panel_frame, Some(panel_api), window, cx));
            window.open_dialog(cx, move |dialog, _, _| dialog.w(px(640.)).title("Settings").child(panel.clone()));
        });
        cx.run_until_parked();
        (store_api, api, updates_api, frame, cx)
    }

    #[test]
    fn pure_helpers_format_status_and_versions() {
        assert_eq!(status_label(AgentStatus::Ready), "Connected");
        assert_eq!(status_label(AgentStatus::Starting), "Starting");
        assert_eq!(status_label(AgentStatus::Error), "Error");

        let baton_claude = AgentVersion {
            agent_id: "claude".into(),
            name: "Claude Code".into(),
            runtime: AgentRuntime::Baton,
            version: Some("0.120.1".into()),
            system: None,
            tested: "0.120.1".into(),
        };
        assert_eq!(version_summary(&baton_claude), "Baton's copy · 0.120.1");

        let system_claude = AgentVersion {
            runtime: AgentRuntime::System,
            system: Some(SystemAgent { path: "/usr/local/bin/claude".into(), version: Some("2.1.0".into()) }),
            ..baton_claude.clone()
        };
        assert_eq!(
            version_summary(&system_claude),
            "Adapter 0.120.1 · Installed on this computer · 2.1.0 · /usr/local/bin/claude"
        );

        let system_dsh = AgentVersion {
            agent_id: "dsh".into(),
            name: "DeepSeek (dsh)".into(),
            runtime: AgentRuntime::System,
            version: Some("0.2.1".into()),
            system: Some(SystemAgent { path: "/usr/local/bin/dsh".into(), version: Some("0.2.0".into()) }),
            tested: "0.2.1".into(),
        };
        assert_eq!(version_summary(&system_dsh), "Installed on this computer · 0.2.0 · /usr/local/bin/dsh");

        let global_dsh = AgentVersion { runtime: AgentRuntime::Baton, version: None, ..system_dsh };
        assert_eq!(version_summary(&global_dsh), "Using the one installed on this computer for now · 0.2.0");
        let new_claude = AgentVersion { version: None, ..baton_claude };
        assert_eq!(version_summary(&new_claude), "Not downloaded yet");
    }

    #[gpui::test]
    fn an_agent_without_a_copy_can_be_downloaded(cx: &mut TestAppContext) {
        let (_, _, updates_api, _, cx) = setup(cx);
        let version = |id: &str, version: Option<&str>, system: Option<&str>| AgentVersion {
            agent_id: id.into(),
            name: id.into(),
            runtime: AgentRuntime::Baton,
            version: version.map(Into::into),
            system: system.map(|v| SystemAgent { path: format!("/bin/{id}"), version: Some(v.into()) }),
            tested: "0.2.1".into(),
        };
        // Claude Code is neither downloaded nor on the computer, dsh only on the computer.
        updates_api.versions.borrow()[0].give(Ok(vec![version("claude", None, None), version("dsh", None, Some("0.2.0"))]));
        cx.run_until_parked();
        assert!(cx.debug_bounds("version-download-claude").is_some());

        click("version-download-dsh", cx);
        assert_eq!(updates_api.installs.borrow()[0].0, "dsh");
        assert!(cx.debug_bounds("version-download-dsh").is_none() && cx.debug_bounds("version-installing-dsh").is_some());
        updates_api.installs.borrow()[0].1.give(Ok(()));
        cx.run_until_parked();
        let reply = updates_api.versions.borrow().last().unwrap().clone();
        reply.give(Ok(vec![version("claude", None, None), version("dsh", Some("0.2.1"), Some("0.2.0"))]));
        cx.run_until_parked();
        assert!(cx.debug_bounds("version-download-dsh").is_none() && cx.debug_bounds("version-installing-dsh").is_none());
    }

    #[gpui::test]
    fn managed_install_unmanaged_install_versions_runtime_and_copy(cx: &mut TestAppContext) {
        let (store_api, api, updates_api, frame, cx) = setup(cx);

        // Initial versions load: claude has Baton + system copy; dsh not installed yet.
        updates_api.versions.borrow()[0].give(Ok(vec![
            AgentVersion {
                agent_id: "claude".into(),
                name: "Claude Code".into(),
                runtime: AgentRuntime::Baton,
                version: Some("0.120.1".into()),
                system: Some(SystemAgent { path: "/usr/local/bin/claude".into(), version: Some("2.1.0".into()) }),
                tested: "0.120.1".into(),
            },
            AgentVersion {
                agent_id: "dsh".into(),
                name: "DeepSeek (dsh)".into(),
                runtime: AgentRuntime::Baton,
                version: None,
                system: None,
                tested: "0.2.1".into(),
            },
        ]));
        cx.run_until_parked();

        assert!(cx.debug_bounds("version-runtime-claude").is_some());
        assert!(cx.debug_bounds("version-runtime-dsh").is_none(), "not installed so no row");
        assert!(cx.debug_bounds("agents-install-dsh").is_some());
        assert!(cx.debug_bounds("agents-install-antigravity").is_some());
        assert!(cx.debug_bounds("agents-stop-claude").is_some());

        // In-place install of managed agent (dsh) uses AgentUpdatesApi, not terminal install_agent.
        click("agents-install-dsh", cx);
        click("agents-install-dsh", cx);
        assert_eq!(updates_api.installs.borrow().len(), 1);
        assert_eq!(updates_api.installs.borrow()[0].0, "dsh");
        assert_eq!(api.installs.borrow().len(), 0);
        // Error shows below the row.
        updates_api.installs.borrow()[0].1.give(Err("npm failed".into()));
        cx.run_until_parked();
        assert!(cx.debug_bounds("agents-install-error-dsh").is_some());

        // Retry succeeds -> reloads agents & versions.
        click("agents-install-dsh", cx);
        assert_eq!(updates_api.installs.borrow().len(), 2);
        store_api.agents.borrow_mut()[1].installed = true;
        updates_api.installs.borrow()[1].1.give(Ok(()));
        cx.run_until_parked();
        let store = frame.read_with(cx, |f, _| f.store.clone());
        assert!(store.read_with(cx, |s, _| s.state.agents[1].installed));
        assert!(cx.debug_bounds("agents-install-dsh").is_none());

        // Unmanaged agent (Antigravity) still uses terminal AgentsApi::install_agent.
        click("agents-install-antigravity", cx);
        click("agents-install-antigravity", cx);
        assert_eq!(api.installs.borrow().len(), 1, "one terminal, however often it is clicked");
        assert_eq!(api.installs.borrow()[0].0, "antigravity");
        api.installs.borrow()[0].1.give(Ok(()));
        cx.run_until_parked();

        // Runtime checkbox toggles to System; error reverts it and shows the error.
        let au = frame.read_with(cx, |f, _| f.agent_updates.clone());
        click("version-runtime-claude", cx);
        assert_eq!(updates_api.runtimes.borrow().len(), 1);
        assert_eq!(updates_api.runtimes.borrow()[0].0, ("claude".into(), AgentRuntime::System));
        assert_eq!(au.read_with(cx, |au, _| au.versions()[0].runtime), AgentRuntime::System);
        updates_api.runtimes.borrow()[0].1.give(Err("could not save".into()));
        cx.run_until_parked();
        assert_eq!(au.read_with(cx, |au, _| au.versions()[0].runtime), AgentRuntime::Baton, "reverted on error");
        assert!(cx.debug_bounds("version-error-claude").is_some());

        // Runtime checkbox succeeds when retried.
        click("version-runtime-claude", cx);
        assert_eq!(updates_api.runtimes.borrow().len(), 2);
        updates_api.runtimes.borrow()[1].1.give(Ok(()));
        cx.run_until_parked();
        assert_eq!(au.read_with(cx, |au, _| au.versions()[0].runtime), AgentRuntime::System);
        assert!(cx.debug_bounds("version-error-claude").is_none());

        // Check for updates -> newer -> Update to {latest} button -> Up to date after update.
        click("agents-check-updates", cx);
        updates_api.checks.borrow()[0].give(Ok(vec![AgentUpdate {
            agent_id: "claude".into(),
            name: "Claude Code".into(),
            current: "0.120.1".into(),
            latest: Some("0.121.0".into()),
            newer: true,
        }]));
        cx.run_until_parked();
        assert!(cx.debug_bounds("version-update-claude").is_some());

        click("version-update-claude", cx);
        assert_eq!(updates_api.updates.borrow()[0].0, ("claude".into(), "0.121.0".into()));
        updates_api.updates.borrow()[0].1.give(Ok(UpdateOutcome { old_still_running: false }));
        cx.run_until_parked();
        assert!(cx.debug_bounds("version-update-claude").is_none());
        assert!(cx.debug_bounds("version-up-to-date-claude").is_some());

        // Stop running agent.
        click("agents-stop-claude", cx);
        assert_eq!(api.stops.borrow()[0].0, "claude");
        api.stops.borrow()[0].1.give(Ok(()));
        cx.run_until_parked();

        // Copy config path.
        click("agents-copy-path", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("/tmp/test/agents.json"));

        // Refresh reloads agents even if settings were closed meanwhile.
        click("agents-refresh", cx);
        cx.update(|window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        store_api.agents.borrow_mut()[1].name = "Updated name".into();
        api.refreshes.borrow()[0].give(Ok(()));
        cx.run_until_parked();
        assert_eq!(store.read_with(cx, |s, _| s.state.agents[1].name.clone()), "Updated name");
    }
}
