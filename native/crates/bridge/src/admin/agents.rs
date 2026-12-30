//! Installed agents, their adapters and moved folders (`baton_core::agents`, `migrate`).

use std::future::Future;

use baton_core::{
    agent_install, agents,
    hub::{AgentInfo, Hub},
    migrate, ops,
};

pub use baton_core::agent_install::{AgentRuntime, AgentUpdate, AgentVersion, SystemAgent, UpdateOutcome};
pub use baton_core::migrate::{
    Candidate as MigrateCandidate, Orphan as MigrateOrphan, ScanResult as MigrateScan, Summary as MigrateSummary,
};

use super::Admin;

/// The updates to offer. An error if npm answered for none of the agents, so that being offline isn't
/// taken for being up to date.
fn newer_ones(checked: Vec<AgentUpdate>) -> Result<Vec<AgentUpdate>, String> {
    if !checked.is_empty() && checked.iter().all(|u| u.latest.is_none()) {
        return Err(t!("Couldn't check for agent updates. Check your internet connection.").to_owned());
    }
    Ok(checked.into_iter().filter(|u| u.newer).collect())
}

impl Admin {
    pub fn refresh_agents(&self) -> impl Future<Output = Result<Vec<AgentInfo>, String>> + Send + 'static {
        self.run(|e| e, |core| async move { ops::refresh_agents(&core).await.map_err(|e| e.message) })
    }

    pub fn install_agent(
        &self,
        agent_id: String,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        self.run(|e| e, move |core| async move { ops::install_agent(&core, &agent_id).await.map_err(|e| e.message) })
    }

    pub fn agent_versions(&self) -> impl Future<Output = Result<Vec<AgentVersion>, String>> + Send + 'static {
        self.run(|e| e, |core| async move { Ok(agent_install::agent_versions(&core).await) })
    }

    pub fn check_agent_updates(&self) -> impl Future<Output = Result<Vec<AgentUpdate>, String>> + Send + 'static {
        self.run(|e| e, |core| async move {
            newer_ones(agent_install::check_all(&core).await)
        })
    }

    pub fn update_agent(
        &self,
        agent_id: String,
        version: String,
    ) -> impl Future<Output = Result<UpdateOutcome, String>> + Send + 'static {
        self.run(|e| e, move |core| async move { agent_install::update(&core, &agent_id, &version).await })
    }

    pub fn set_agent_runtime(
        &self,
        agent_id: String,
        runtime: AgentRuntime,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        self.run(|e| e, move |core| async move { ops::set_agent_runtime(&core, agent_id, runtime).await })
    }

    pub fn stop_agent(
        &self,
        agent_id: String,
    ) -> impl Future<Output = Result<(), String>> + Send + 'static {
        self.run(|e| e, move |core| async move {
            core.state::<Hub>().stop(&agent_id).await;
            Ok(())
        })
    }

    pub fn agents_config_path(&self) -> String {
        agents::config_path(self.core.config_dir()).display().to_string()
    }

    pub fn migrate_orphans(&self) -> impl Future<Output = Result<Vec<MigrateOrphan>, String>> + Send + 'static {
        self.run(|e| e, |core| async move { migrate::migrate_orphans(&core).await.map_err(|e| e.message) })
    }

    pub fn migrate_scan(
        &self,
        workspace: String,
    ) -> impl Future<Output = Result<MigrateScan, String>> + Send + 'static {
        self.run(|e| e, move |core| async move { migrate::migrate_scan(&core, workspace).await.map_err(|e| e.message) })
    }

    pub fn migrate_apply(
        &self,
        old_path: String,
        new_path: String,
        workspace: Option<String>,
    ) -> impl Future<Output = Result<MigrateSummary, String>> + Send + 'static {
        self.run(|e| e, move |core| async move {
            migrate::migrate_apply(&core, old_path, new_path, workspace).await.map_err(|e| e.message)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::AgentRuntime;
    use crate::{Backend, Dirs};

    #[test]
    fn being_offline_is_not_being_up_to_date() {
        let checked = |latest: Option<&str>, newer| super::AgentUpdate {
            agent_id: "claude".into(),
            name: "Claude Code".into(),
            current: "1.0.0".into(),
            latest: latest.map(Into::into),
            newer,
        };
        assert!(super::newer_ones(vec![checked(None, false), checked(None, false)]).is_err());
        assert_eq!(super::newer_ones(vec![checked(None, false), checked(Some("1.0.0"), false)]), Ok(vec![]));
        assert_eq!(super::newer_ones(vec![checked(Some("1.1.0"), true)]).unwrap().len(), 1);
        assert_eq!(super::newer_ones(vec![]), Ok(vec![]));
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("baton-admin-agents-{name}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn dirs(&self) -> Dirs {
            Dirs { config: self.0.join("config"), data: self.0.join("data") }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn config_path_and_managed_agents() {
        let tmp = TempDir::new("config");
        let (backend, _rx) = Backend::start(tmp.dirs(), "0.1.0").unwrap();
        let admin = backend.admin();

        let path = admin.agents_config_path();
        assert!(path.ends_with("agents.json"));

        assert!(backend.core().options().managed_agents);
        let versions = futures_executor::block_on(admin.agent_versions()).unwrap();
        let ids: Vec<&str> = versions.iter().map(|v| v.agent_id.as_str()).collect();
        assert_eq!(ids, ["claude", "dsh", "codex", "opencode"]);
        assert!(versions.iter().all(|v| v.runtime == AgentRuntime::Baton));
        assert!(versions.iter().all(|v| v.version.is_none()));

        futures_executor::block_on(admin.set_agent_runtime("claude".into(), AgentRuntime::System)).unwrap();
        let after = futures_executor::block_on(admin.agent_versions()).unwrap();
        let claude_ver = after.iter().find(|v| v.agent_id == "claude").unwrap();
        assert_eq!(claude_ver.runtime, AgentRuntime::System);

        let raw = std::fs::read_to_string(&path).unwrap();
        let defs: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let claude = defs.as_array().unwrap().iter().find(|d| d["id"] == "claude").unwrap();
        assert_eq!(claude["runtime"], "system");

        futures_executor::block_on(admin.set_agent_runtime("claude".into(), AgentRuntime::Baton)).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let defs: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let claude = defs.as_array().unwrap().iter().find(|d| d["id"] == "claude").unwrap();
        assert!(claude.get("runtime").is_none());

        // Non-managed agent rejects set_agent_runtime.
        assert!(futures_executor::block_on(admin.set_agent_runtime("antigravity".into(), AgentRuntime::System)).is_err());

        // list_agents reports `managed: true` on managed agents and `false` on antigravity.
        let listed = futures_executor::block_on(backend.list_agents()).unwrap();
        let by_id = |id: &str| listed.iter().find(|a| a.id == id).unwrap();
        assert!(by_id("claude").install.as_ref().unwrap().managed);
        assert!(by_id("dsh").install.as_ref().unwrap().managed);
        assert!(!by_id("antigravity").install.as_ref().unwrap().managed);
    }
}
