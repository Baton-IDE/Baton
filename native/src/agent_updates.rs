//! Versions, updates and downloads of Baton-managed agents (`claude`, `codex`, `dsh`, `opencode`).
//!
//! One [`AgentUpdates`] entity lives on [`Frame`] and is shared by all windows, so the Agents
//! settings tab, the notification centre and the toasts always agree.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use baton_bridge::{Admin, AgentRuntime, AgentUpdate, AgentVersion, UpdateOutcome};
use baton_model::AgentInstallState;
use gpui::{App, Context, Entity, EventEmitter, Subscription, Window};

use crate::{
    notices::{self, NewNotice, Target},
    settings::{self, SettingsTab},
    shell_frame::Frame,
    store::{AgentInstall, Store, StoreEvent},
    store_api::Reply,
    toast::{self, Toast},
};

const FIRST_CHECK: Duration = Duration::from_secs(5);
const NEXT_CHECK: Duration = Duration::from_secs(6 * 60 * 60);

const MANAGED_AGENT_IDS: &[&str] = &["claude", "codex", "dsh", "opencode"];

/// Key used in [`crate::notices::Notices`] for an agent's update offer.
pub fn notice_key(agent_id: &str) -> String {
    format!("agent-update:{agent_id}")
}

/// Whether Baton's own copy of `agent_id` is used for `runtime`.
///
/// Claude Code and Codex always run through Baton's ACP adapter; `dsh` and `opencode` bypass
/// Baton's copy when set to [`AgentRuntime::System`].
pub fn uses_baton_copy(agent_id: &str, runtime: AgentRuntime) -> bool {
    runtime == AgentRuntime::Baton || matches!(agent_id, "claude" | "codex")
}

/// What [`AgentUpdates`] needs from the bridge's [`Admin`], so tests can stand in for it.
pub trait AgentUpdatesApi {
    fn versions(&self) -> Reply<Result<Vec<AgentVersion>, String>>;
    fn check(&self) -> Reply<Result<Vec<AgentUpdate>, String>>;
    fn update(&self, agent_id: String, version: String) -> Reply<Result<UpdateOutcome, String>>;
    fn set_runtime(&self, agent_id: String, runtime: AgentRuntime) -> Reply<Result<(), String>>;
    fn install(&self, agent_id: String) -> Reply<Result<(), String>>;
}

impl AgentUpdatesApi for Admin {
    fn versions(&self) -> Reply<Result<Vec<AgentVersion>, String>> {
        Box::pin(Admin::agent_versions(self))
    }

    fn check(&self) -> Reply<Result<Vec<AgentUpdate>, String>> {
        Box::pin(Admin::check_agent_updates(self))
    }

    fn update(&self, agent_id: String, version: String) -> Reply<Result<UpdateOutcome, String>> {
        Box::pin(Admin::update_agent(self, agent_id, version))
    }

    fn set_runtime(&self, agent_id: String, runtime: AgentRuntime) -> Reply<Result<(), String>> {
        Box::pin(Admin::set_agent_runtime(self, agent_id, runtime))
    }

    fn install(&self, agent_id: String) -> Reply<Result<(), String>> {
        Box::pin(Admin::install_agent(self, agent_id))
    }
}

/// Window-facing toast events emitted by [`AgentUpdates`] for the active window.
pub enum AgentUpdatesEvent {
    /// Newly discovered updates from one check (never empty).
    Available(Vec<AgentUpdate>),
    Updated {
        name: String,
        version: String,
        old_still_running: bool,
    },
    UpdateFailed {
        name: String,
        error: String,
    },
    CheckFailed(String),
    /// A managed install failed that wasn't started via `update` or `install` here.
    InstallFailed {
        name: String,
        error: String,
    },
}

pub struct AgentUpdates {
    store: Entity<Store>,
    /// `None` in the demo and before `connect`.
    api: Option<Rc<dyn AgentUpdatesApi>>,
    versions: Vec<AgentVersion>,
    versions_seq: u64,
    available: BTreeMap<String, AgentUpdate>,
    /// Version already announced for each agent in this run, so later checks don't re-unread notices.
    announced: HashMap<String, String>,
    /// Agents currently downloading (agent id → version), driven by `agent-install` events.
    installing: HashMap<String, String>,
    /// Agents with an `update()` call currently in flight.
    updating: HashSet<String>,
    /// Agents with an in-place `install()` call currently in flight.
    user_installing: HashSet<String>,
    /// Agents with a `set_runtime()` call currently in flight.
    saving_runtime: HashSet<String>,
    /// Last error per agent (install, update or runtime switch).
    errors: HashMap<String, String>,
    /// Last error of a user-initiated update check.
    check_error: Option<String>,
    /// Agents updated while a busy process was still running with the old version.
    old_running: HashSet<String>,
    /// A check is running; `true` if the user asked for it.
    checking: Option<bool>,
    /// At least one check has succeeded in this run.
    checked: bool,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<AgentUpdatesEvent> for AgentUpdates {}

impl AgentUpdates {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let on_install = cx.subscribe(&store, |this, _, event: &AgentInstall, cx| {
            this.on_store_install(event, cx);
        });
        let on_store = cx.subscribe(&store, |this, store, event: &StoreEvent, cx| {
            let StoreEvent::Changed(changes) = event;
            if changes.agents_changed && !this.old_running.is_empty() {
                let agents = &store.read(cx).state.agents;
                let before = this.old_running.len();
                this.old_running.retain(|id| agents.iter().any(|a| a.id == *id && a.running));
                if this.old_running.len() != before {
                    cx.notify();
                }
            }
        });
        Self {
            store,
            api: None,
            versions: Vec::new(),
            versions_seq: 0,
            available: BTreeMap::new(),
            announced: HashMap::new(),
            installing: HashMap::new(),
            updating: HashSet::new(),
            user_installing: HashSet::new(),
            saving_runtime: HashSet::new(),
            errors: HashMap::new(),
            check_error: None,
            old_running: HashSet::new(),
            checking: None,
            checked: false,
            _subscriptions: [on_install, on_store],
        }
    }

    /// Loads current versions and starts checking for newer ones (5 s after start, then every 6 h).
    /// Unlike [`crate::update::Updates`], runs in dev builds too.
    pub fn connect(&mut self, api: Rc<dyn AgentUpdatesApi>, cx: &mut Context<Self>) {
        self.api = Some(api);
        self.load_versions(cx);
        cx.spawn(async move |this, cx| {
            let mut pause = FIRST_CHECK;
            loop {
                cx.background_executor().timer(pause).await;
                if this.update(cx, |this, cx| this.check(false, cx)).is_err() {
                    return;
                }
                pause = NEXT_CHECK;
            }
        })
        .detach();
    }

    pub fn connected(&self) -> bool {
        self.api.is_some()
    }

    pub fn versions(&self) -> &[AgentVersion] {
        &self.versions
    }

    pub fn available(&self, agent_id: &str) -> Option<&AgentUpdate> {
        self.available.get(agent_id)
    }

    pub fn installing(&self, agent_id: &str) -> Option<&str> {
        self.installing.get(agent_id).map(String::as_str)
    }

    pub fn is_updating(&self, agent_id: &str) -> bool {
        self.updating.contains(agent_id)
    }

    pub fn is_user_installing(&self, agent_id: &str) -> bool {
        self.user_installing.contains(agent_id)
    }

    pub fn is_saving_runtime(&self, agent_id: &str) -> bool {
        self.saving_runtime.contains(agent_id)
    }

    pub fn error(&self, agent_id: &str) -> Option<&str> {
        self.errors.get(agent_id).map(String::as_str)
    }

    pub fn check_error(&self) -> Option<&str> {
        self.check_error.as_deref()
    }

    pub fn is_old_running(&self, agent_id: &str) -> bool {
        self.old_running.contains(agent_id)
    }

    pub fn checking_by_user(&self) -> bool {
        self.checking == Some(true)
    }

    pub fn checked(&self) -> bool {
        self.checked
    }

    /// Re-reads installed and system versions from the backend.
    pub fn refresh_versions(&mut self, cx: &mut Context<Self>) {
        self.load_versions(cx);
    }

    fn load_versions(&mut self, cx: &mut Context<Self>) {
        let Some(api) = &self.api else { return };
        self.versions_seq += 1;
        let seq = self.versions_seq;
        let reply = api.versions();
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.versions_seq {
                    return;
                }
                if let Ok(mut versions) = result {
                    for next in &mut versions {
                        if this.saving_runtime.contains(&next.agent_id)
                            && let Some(prev) = this.versions.iter().find(|v| v.agent_id == next.agent_id)
                        {
                            next.runtime = prev.runtime;
                        }
                    }
                    this.versions = versions;
                    for v in &this.versions {
                        if !uses_baton_copy(&v.agent_id, v.runtime) {
                            this.available.remove(&v.agent_id);
                            this.announced.remove(&v.agent_id);
                            notices::withdraw(&notice_key(&v.agent_id), cx);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn runtime_of(&self, agent_id: &str) -> AgentRuntime {
        self.versions
            .iter()
            .find(|v| v.agent_id == agent_id)
            .map_or(AgentRuntime::Baton, |v| v.runtime)
    }

    fn agent_name(&self, agent_id: &str, cx: &App) -> String {
        if let Some(v) = self.versions.iter().find(|v| v.agent_id == agent_id) {
            return v.name.clone();
        }
        if let Some(a) = self.store.read(cx).state.agents.iter().find(|a| a.id == agent_id) {
            return a.name.clone();
        }
        agent_id.to_owned()
    }

    /// Checks npm for newer versions of Baton-managed agents.
    /// Only a check asked for by the user reports errors; automatic checks fail silently.
    pub fn check(&mut self, by_user: bool, cx: &mut Context<Self>) {
        let Some(api) = &self.api else { return };
        if let Some(asked) = &mut self.checking {
            *asked |= by_user;
            if by_user {
                self.check_error = None;
                cx.notify();
            }
            return;
        }
        self.checking = Some(by_user);
        if by_user {
            self.check_error = None;
            cx.notify();
        }
        let reply = api.check();
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| this.checked_result(result, cx));
        })
        .detach();
    }

    fn checked_result(&mut self, result: Result<Vec<AgentUpdate>, String>, cx: &mut Context<Self>) {
        let by_user = self.checking.take().unwrap_or(false);
        match result {
            Ok(updates) => {
                self.checked = true;
                self.check_error = None;
                let eligible: Vec<AgentUpdate> = updates
                    .into_iter()
                    .filter(|u| u.newer && u.latest.is_some() && uses_baton_copy(&u.agent_id, self.runtime_of(&u.agent_id)))
                    .collect();

                let found_ids: HashSet<&str> = eligible.iter().map(|u| u.agent_id.as_str()).collect();
                let mut known_ids: HashSet<String> = MANAGED_AGENT_IDS.iter().map(|s| (*s).to_owned()).collect();
                known_ids.extend(self.versions.iter().map(|v| v.agent_id.clone()));
                known_ids.extend(self.available.keys().cloned());
                for id in known_ids {
                    if !found_ids.contains(id.as_str()) && !self.updating.contains(&id) {
                        self.available.remove(&id);
                        self.announced.remove(&id);
                        notices::withdraw(&notice_key(&id), cx);
                    }
                }

                let mut newly_found = Vec::new();
                for update in eligible {
                    if self.updating.contains(&update.agent_id) {
                        continue;
                    }
                    let Some(latest) = update.latest.clone() else { continue };
                    self.available.insert(update.agent_id.clone(), update.clone());
                    let already = self.announced.get(&update.agent_id).map(String::as_str) == Some(latest.as_str());
                    if !already {
                        self.announced.insert(update.agent_id.clone(), latest.clone());
                        let handle = cx.entity().downgrade();
                        let aid = update.agent_id.clone();
                        let entry = NewNotice::info(t!("You have {current}.", current = update.current))
                            .title(t!("{name} {version} is available", name = update.name, version = latest))
                            .key(notice_key(&update.agent_id))
                            .target(Target::Settings(SettingsTab::Agents.id()))
                            .action(t!("Update"), move |_, cx| {
                                let _ = handle.update(cx, |this, cx| this.update(&aid, cx));
                            });
                        notices::post(entry, cx);
                        newly_found.push(update);
                    }
                }

                if !newly_found.is_empty() {
                    cx.emit(AgentUpdatesEvent::Available(newly_found));
                }
            }
            Err(error) if by_user => {
                self.check_error = Some(error.clone());
                cx.emit(AgentUpdatesEvent::CheckFailed(error));
            }
            Err(error) => eprintln!("Skipped the agent update check: {error}"),
        }
        cx.notify();
    }

    /// Updates a managed agent to its currently offered version. Never runs two updates for the same
    /// agent at once.
    pub fn update(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if self.updating.contains(agent_id) || self.user_installing.contains(agent_id) {
            return;
        }
        let Some(offer) = self.available.get(agent_id).cloned() else { return };
        let Some(version) = offer.latest.clone() else { return };

        let id = agent_id.to_owned();
        let name = offer.name;
        self.updating.insert(id.clone());
        self.errors.remove(&id);
        cx.notify();

        let reply = api.update(id.clone(), version.clone());
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                this.updating.remove(&id);
                match result {
                    Ok(outcome) => {
                        this.available.remove(&id);
                        this.announced.remove(&id);
                        this.errors.remove(&id);
                        if outcome.old_still_running {
                            this.old_running.insert(id.clone());
                        } else {
                            this.old_running.remove(&id);
                        }
                        notices::withdraw(&notice_key(&id), cx);
                        this.load_versions(cx);
                        this.store.update(cx, |store, cx| store.reload_agents(cx));
                        cx.emit(AgentUpdatesEvent::Updated {
                            name,
                            version,
                            old_still_running: outcome.old_still_running,
                        });
                    }
                    Err(error) => {
                        this.errors.insert(id.clone(), error.clone());
                        cx.emit(AgentUpdatesEvent::UpdateFailed { name, error });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads a managed agent into Baton's data folder in place.
    pub fn install(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if self.user_installing.contains(agent_id) || self.updating.contains(agent_id) {
            return;
        }
        let id = agent_id.to_owned();
        self.user_installing.insert(id.clone());
        self.errors.remove(&id);
        cx.notify();

        let reply = api.install(id.clone());
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                this.user_installing.remove(&id);
                if let Err(error) = result {
                    this.errors.insert(id.clone(), error);
                }
                this.load_versions(cx);
                this.store.update(cx, |store, cx| store.reload_agents(cx));
                cx.notify();
            });
        })
        .detach();
    }

    /// Switches a managed agent between Baton's own copy and the program installed on this computer.
    pub fn set_runtime(&mut self, agent_id: &str, runtime: AgentRuntime, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        if self.saving_runtime.contains(agent_id) {
            return;
        }
        let Some(entry) = self.versions.iter_mut().find(|v| v.agent_id == agent_id) else { return };
        let previous = entry.runtime;
        if previous == runtime {
            return;
        }
        entry.runtime = runtime;
        let id = agent_id.to_owned();
        self.saving_runtime.insert(id.clone());
        self.errors.remove(&id);
        cx.notify();

        let reply = api.set_runtime(id.clone(), runtime);
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            let _ = this.update(cx, |this, cx| {
                this.saving_runtime.remove(&id);
                match result {
                    Ok(()) => {
                        if !uses_baton_copy(&id, runtime) {
                            this.available.remove(&id);
                            this.announced.remove(&id);
                            notices::withdraw(&notice_key(&id), cx);
                        }
                        this.load_versions(cx);
                        this.store.update(cx, |store, cx| store.reload_agents(cx));
                    }
                    Err(error) => {
                        if let Some(entry) = this.versions.iter_mut().find(|v| v.agent_id == id) {
                            entry.runtime = previous;
                        }
                        this.errors.insert(id.clone(), error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_store_install(&mut self, event: &AgentInstall, cx: &mut Context<Self>) {
        match event.state {
            AgentInstallState::Installing => {
                self.installing.insert(event.agent_id.clone(), event.version.clone());
                cx.notify();
            }
            AgentInstallState::Done => {
                self.installing.remove(&event.agent_id);
                self.errors.remove(&event.agent_id);
                self.load_versions(cx);
                self.store.update(cx, |store, cx| store.reload_agents(cx));
                cx.notify();
            }
            AgentInstallState::Failed => {
                self.installing.remove(&event.agent_id);
                let started_here =
                    self.updating.contains(&event.agent_id) || self.user_installing.contains(&event.agent_id);
                let error = event
                    .error
                    .clone()
                    .filter(|e| !e.trim().is_empty())
                    .unwrap_or_else(|| t!("Installation failed.").into());
                // The answer of a call made here may come before this event; it has told the error already.
                if !started_here && self.errors.get(&event.agent_id) != Some(&error) {
                    self.errors.insert(event.agent_id.clone(), error.clone());
                    let name = self.agent_name(&event.agent_id, cx);
                    cx.emit(AgentUpdatesEvent::InstallFailed { name, error });
                }
                self.load_versions(cx);
                self.store.update(cx, |store, cx| store.reload_agents(cx));
                cx.notify();
            }
        }
    }
}

/// Follows [`AgentUpdates`] for the active window.
pub fn on_event(frame: &Entity<Frame>, event: &AgentUpdatesEvent, window: &mut Window, cx: &mut App) {
    match event {
        AgentUpdatesEvent::Available(list) if list.len() == 1 => {
            let u = &list[0];
            let latest = u.latest.as_deref().unwrap_or("");
            let title = t!("{name} {version} is available", name = u.name, version = latest);
            let body = t!("You have {current}.", current = u.current);
            let updates = frame.read(cx).agent_updates.clone();
            let aid = u.agent_id.clone();
            toast::brief(
                window,
                Toast::info(body).title(title).action(t!("Update"), move |_, cx| {
                    updates.update(cx, |au, cx| au.update(&aid, cx));
                }),
                cx,
            );
        }
        AgentUpdatesEvent::Available(list) if list.len() > 1 => {
            let names = list.iter().map(|u| u.name.as_str()).collect::<Vec<_>>().join(", ");
            let frame = frame.clone();
            toast::brief(
                window,
                Toast::info(t!("Updates are available: {names}", names)).action(
                    t!("Open settings"),
                    move |window, cx| settings::open(&frame, SettingsTab::Agents, window, cx),
                ),
                cx,
            );
        }
        AgentUpdatesEvent::Available(_) => {}
        AgentUpdatesEvent::Updated { name, version, old_still_running } => {
            let body = if *old_still_running {
                t!(
                    "{name} was updated to {version}. The running agent keeps using the old version until it is stopped or Baton restarts.",
                    name,
                    version
                )
            } else {
                t!("{name} was updated to {version}", name, version)
            };
            toast::push(window, Toast::success(body).target(Target::Settings(SettingsTab::Agents.id())), cx);
        }
        AgentUpdatesEvent::UpdateFailed { name, error } => {
            toast::push(
                window,
                Toast::error(error.clone())
                    .title(t!("Couldn't update {name}", name))
                    .target(Target::Settings(SettingsTab::Agents.id())),
                cx,
            );
        }
        AgentUpdatesEvent::CheckFailed(error) => {
            toast::push(window, Toast::error(error.clone()).target(Target::Settings(SettingsTab::Agents.id())), cx);
        }
        AgentUpdatesEvent::InstallFailed { name, error } => {
            toast::push(
                window,
                Toast::error(error.clone())
                    .title(t!("Couldn't install {name}", name))
                    .target(Target::Settings(SettingsTab::Agents.id())),
                cx,
            );
        }
    }
}

#[cfg(test)]
#[path = "agent_updates_tests.rs"]
mod tests;
