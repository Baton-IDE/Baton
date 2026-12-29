//! Installed extensions, the registry, and extensions being made (`baton_core::extensions`).

use std::future::Future;
use std::path::Path;

use baton_core::{
    extensions::{self, InstalledExtension, Registry},
    lang_servers::{self, ServerStatus},
};
use baton_ext::permissions::Permissions;

use super::Admin;

impl Admin {
    /// The list at an https address or an absolute local path of an `index.json`.
    pub fn fetch_registry(&self, url: String) -> impl Future<Output = Result<Registry, String>> + Send + use<> {
        self.run(|stopped| stopped, |_| async move { extensions::ext_fetch_registry(url).await.map_err(|e| e.message) })
    }

    /// Installs an extension of that registry, or replaces the version that is there.
    pub fn install_extension(&self, url: String, id: String) -> impl Future<Output = Result<(), String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            |core| async move {
                extensions::ext_install(&core, core.version().to_owned(), url, id)
                    .await
                    .map(|_| ())
                    .map_err(|e| e.message)
            },
        )
    }

    /// Installs the extension being made in `folder` (absolute) as a copy and remembers the folder; gives its id.
    /// Also replaces an installed one with the same id.
    pub fn load_dev_extension(&self, folder: String) -> impl Future<Output = Result<String, String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            |core| async move {
                extensions::ext_dev_load(&core, core.version().to_owned(), folder)
                    .await
                    .map(|ext| ext.manifest.id)
                    .map_err(|e| e.message)
            },
        )
    }

    /// Copies the folder again if something in it changed; tells whether it did. On an error the last copy stays.
    pub fn sync_dev_extension(&self, id: String) -> impl Future<Output = Result<bool, String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            |core| async move {
                extensions::ext_dev_sync(&core, core.version().to_owned(), id)
                    .await
                    .map_err(|e| e.message)
            },
        )
    }

    /// Writes the starter example to a new folder `<parent>/<id>` and gives that folder; loads nothing.
    pub fn create_extension(&self, parent: String, id: String, name: String) -> impl Future<Output = Result<String, String>> + Send + use<> {
        self.block(|stopped| stopped, move |_| write_template(&parent, &id, &name))
    }

    pub fn uninstall_extension(&self, id: String) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let shared = self.extensions.clone();
        self.run(|stopped| stopped, |core| async move {
            // One that still runs in a window would save its passwords again after they were deleted.
            let _no_saving = shared.lock_secrets().await;
            extensions::ext_uninstall(&core, id).await.map_err(|e| e.message)
        })
    }

    pub fn enable_extension(&self, id: String, enabled: bool) -> impl Future<Output = Result<(), String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            move |core| async move { extensions::ext_set_enabled(&core, id, enabled).await.map_err(|e| e.message) },
        )
    }

    pub fn installed_extensions(&self) -> impl Future<Output = Result<Vec<InstalledExtension>, String>> + Send + use<> {
        self.run(|stopped| stopped, |core| async move { extensions::ext_list_installed(&core).await.map_err(|e| e.message) })
    }

    /// Saves what the user allows an extension to do, instead of what was allowed before. Kept over updates from the
    /// same place, and forgotten when it is uninstalled or comes from another one.
    pub fn grant_extension(&self, id: String, granted: &Permissions) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let granted = granted.to_map();
        self.run(
            |stopped| stopped,
            move |core| async move { extensions::ext_set_granted(&core, id, granted).await.map_err(|e| e.message) },
        )
    }

    /// Asks again before requests to `origin`, which was always allowed. One that runs has to be restarted.
    pub fn forget_origin(&self, id: String, origin: String) -> impl Future<Output = Result<(), String>> + Send + use<> {
        let shared = self.extensions.clone();
        self.run(|stopped| stopped, move |core| async move {
            extensions::ext_set_origin(&core, id.clone(), origin.clone(), None).await.map_err(|e| e.message)?;
            shared.forget_origin(&id, &origin);
            Ok(())
        })
    }

    /// Reads one UTF-8 file from an installed extension (capped by core at 1 MB).
    pub fn read_extension_file(&self, id: String, path: String) -> impl Future<Output = Result<String, String>> + Send + use<> {
        self.run(|stopped| stopped, |core| async move { extensions::ext_read_file(&core, id, path).await.map_err(|e| e.message) })
    }

    /// The language servers of all installed extensions.
    pub fn language_servers(&self) -> impl Future<Output = Result<Vec<ServerStatus>, String>> + Send + use<> {
        self.run(|stopped| stopped, |core| async move { lang_servers::list_servers(&core).await.map_err(|e| e.message) })
    }

    pub fn install_language_server(&self, extension: String, server: String) -> impl Future<Output = Result<(), String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            |core| async move { lang_servers::install_server(&core, extension, server).await.map_err(|e| e.message) },
        )
    }

    pub fn uninstall_language_server(&self, extension: String, server: String) -> impl Future<Output = Result<(), String>> + Send + use<> {
        self.run(
            |stopped| stopped,
            |core| async move { lang_servers::uninstall_server(&core, extension, server).await.map_err(|e| e.message) },
        )
    }
}

fn write_template(parent: &str, id: &str, name: &str) -> Result<String, String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
        return Err(t!("Enter an extension id of 1–64 lowercase letters, numbers, or “-”.").into());
    }
    let name = name.trim();
    if name.chars().any(char::is_control) || !(1..=60).contains(&name.chars().count()) {
        return Err(t!("Enter an extension name of 1–60 characters on one line.").into());
    }
    let parent = Path::new(parent);
    if !parent.is_absolute() || !parent.is_dir() {
        return Err(t!("Couldn't find the folder to create the extension in: {path}", path = parent.display()));
    }
    let target = parent.join(id);
    // Fails for anything that is there already, a broken link too.
    std::fs::create_dir(&target).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => t!("A folder or file with this name already exists: {path}", path = target.display()),
        _ => t!("Couldn't create the extension folder: {e}", e),
    })?;
    for (path, contents) in baton_ext::template::files(id, name) {
        if let Err(e) = std::fs::write(target.join(path), contents) {
            let _ = std::fs::remove_dir_all(&target);
            return Err(t!("Couldn't write the extension file: {e}", e));
        }
    }
    Ok(target.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use crate::Backend;
    use baton_core::Dirs;

    /// Refuses extensions requiring a newer Baton while installing the repo's own entries at 0.3.4.
    #[test]
    fn checks_minimum_baton_version() {
        let root = std::env::temp_dir().join(format!("baton-admin-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let registry = root.join("registry");
        std::fs::create_dir_all(registry.join("theme-nord")).unwrap();
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../extensions");
        std::fs::copy(format!("{source}/theme-nord/extension.json"), registry.join("theme-nord/extension.json")).unwrap();
        let mut index: serde_json::Value =
            serde_json::from_slice(&std::fs::read(format!("{source}/index.json")).unwrap()).unwrap();
        for entry in index["extensions"].as_array_mut().unwrap() {
            entry["baton"] = "99.0.0".into();
        }
        let future_url = registry.join("index.json");
        std::fs::write(&future_url, index.to_string()).unwrap();
        let future_url = future_url.to_str().unwrap().to_owned();
        let repo_url = format!("{source}/index.json");

        let dirs = Dirs { config: root.join("config"), data: root.join("data") };
        let (backend, _events) = Backend::start(dirs, "0.3.4").unwrap();
        let admin = backend.admin();
        futures_executor::block_on(async {
            assert!(admin.fetch_registry(future_url.clone()).await.unwrap().extensions.iter().any(|e| e.id == "theme-nord"));
            let err = admin.install_extension(future_url, "theme-nord".into()).await.unwrap_err();
            assert_eq!(err, "This extension needs Baton 99.0.0 or later.");

            admin.install_extension(repo_url, "theme-nord".into()).await.unwrap();
            let raw = admin.read_extension_file("theme-nord".into(), "extension.json".into()).await.unwrap();
            assert!(raw.contains("\"theme-nord\""));
            admin.enable_extension("theme-nord".into(), false).await.unwrap();
            let installed = admin.installed_extensions().await.unwrap();
            assert_eq!(installed.iter().map(|e| (e.manifest.id.as_str(), e.enabled)).collect::<Vec<_>>(), [("theme-nord", false)]);
            admin.uninstall_extension("theme-nord".into()).await.unwrap();
            assert!(admin.installed_extensions().await.unwrap().is_empty());
        });
        backend.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn create_load_and_sync_dev_extension() {
        let root = std::env::temp_dir().join(format!("baton-admin-dev-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let projects = root.join("projects");
        std::fs::create_dir_all(&projects).unwrap();

        let dirs = Dirs { config: root.join("config"), data: root.join("data") };
        let (backend, _events) = Backend::start(dirs, "0.4.0").unwrap();
        let admin = backend.admin();
        let projects_str = projects.to_string_lossy().into_owned();

        futures_executor::block_on(async {
            // Validation errors.
            assert!(admin.create_extension(projects_str.clone(), "Bad_Id".into(), "Good".into()).await.is_err());
            assert!(admin.create_extension(projects_str.clone(), "a".repeat(65), "Good".into()).await.is_err());
            assert!(admin.create_extension(projects_str.clone(), "ok-id".into(), "".into()).await.is_err());
            assert!(admin.create_extension(projects_str.clone(), "ok-id".into(), "a".repeat(61)).await.is_err());
            assert!(admin.create_extension(projects_str.clone(), "ok-id".into(), "bad\nname".into()).await.is_err());

            // Create starter with quotes/backslashes in name -> JSON-escaped cleanly; loads nothing yet.
            let name = "내 \"메모\" \\ 테스트";
            let folder = admin.create_extension(projects_str.clone(), "my-notes".into(), name.into()).await.unwrap();
            assert!(admin.installed_extensions().await.unwrap().is_empty());
            assert!(std::path::Path::new(&folder).join("baton.d.ts").is_file());
            assert!(std::path::Path::new(&folder).join("jsconfig.json").is_file());
            assert!(std::path::Path::new(&folder).join(".gitignore").is_file());

            // Refuses to overwrite existing folder.
            assert!(admin.create_extension(projects_str.clone(), "my-notes".into(), "Again".into()).await.is_err());

            // Load and verify parsed manifest + dev_folder.
            let loaded_id = admin.load_dev_extension(folder.clone()).await.unwrap();
            assert_eq!(loaded_id, "my-notes");
            let installed = admin.installed_extensions().await.unwrap();
            assert_eq!(installed.len(), 1);
            assert_eq!(installed[0].manifest.name, name);
            assert!(installed[0].dev_folder().is_some());

            // Unchanged sync is false; edit + wait past settle -> true.
            assert!(!admin.sync_dev_extension("my-notes".into()).await.unwrap());
            let main_path = std::path::Path::new(&folder).join("main.js");
            let updated = format!("{}\n// edited\n", std::fs::read_to_string(&main_path).unwrap());
            std::fs::write(&main_path, updated).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(330));
            assert!(admin.sync_dev_extension("my-notes".into()).await.unwrap());
            assert!(admin.read_extension_file("my-notes".into(), "main.js".into()).await.unwrap().contains("// edited"));
        });

        backend.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }
}
