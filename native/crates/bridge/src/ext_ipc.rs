//! Connections of extensions to apps on this computer. An extension only names the app; where that is, is decided here.

use baton_ext::permissions::IPC_APPS;

use crate::ext_socket::Stream;
use endpoints::Places;

/// An app of [`IPC_APPS`].
#[derive(Debug)]
struct Known {
    name: &'static str,
    /// Its endpoints are called this and a number from 0 to 9.
    endpoint: &'static str,
    /// Where its Flatpak and Snap have them, below the usual folders.
    #[cfg_attr(windows, allow(dead_code))]
    folders: &'static [&'static str],
    off: &'static str,
}

const KNOWN: &[Known] = &[Known {
    name: "discord",
    endpoint: "discord-ipc-",
    folders: &["app/com.discordapp.Discord", "snap.discord"],
    off: mark!("Discord isn't running."),
}];

/// The apps that one extension may connect to.
pub(crate) struct Apps {
    allowed: Vec<String>,
    places: Places,
}

/// One that it may connect to.
#[derive(Debug)]
pub(crate) struct App {
    known: &'static Known,
    places: Places,
}

impl Apps {
    pub fn new(allowed: Vec<String>) -> Self {
        Self { allowed, places: Places::of_system() }
    }

    pub fn find(&self, name: &str) -> Result<App, String> {
        let known = KNOWN.iter().find(|known| known.name == name && IPC_APPS.contains(&name));
        let known = known.ok_or(t!("This version of Baton can't connect to that app."))?;
        if !self.allowed.iter().any(|allowed| allowed == name) {
            return Err(t!("To connect to {name}, list it in the ipc permission.", name));
        }
        Ok(App { known, places: self.places.clone() })
    }
}

impl App {
    /// To the first endpoint that takes the connection. May wait, so the caller limits the time.
    pub async fn connect(self) -> Result<Stream, String> {
        self.places.open(self.known).await.ok_or_else(|| baton_i18n::text(self.known.off).into())
    }
}

#[cfg(unix)]
mod endpoints {
    use std::collections::HashSet;
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    use std::path::{Path, PathBuf};

    use tokio::net::UnixStream;

    use super::{Known, Stream};

    #[derive(Clone, Debug)]
    pub struct Places {
        pub dirs: Vec<PathBuf>,
        /// Whose endpoints are taken, besides those of root.
        pub user: u32,
    }

    /// A path to look at, and which of the folders it is below.
    pub struct Candidate {
        pub path: PathBuf,
        dir: PathBuf,
    }

    impl Places {
        pub fn of_system() -> Self {
            let dirs = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"].into_iter().filter_map(std::env::var_os).map(PathBuf::from);
            // SAFETY: it only returns a number and can't fail.
            Self { dirs: dirs.chain([PathBuf::from("/tmp")]).collect(), user: unsafe { libc::geteuid() } }
        }

        pub fn candidates(&self, app: &Known) -> Vec<Candidate> {
            let mut seen = HashSet::new();
            let mut all = Vec::new();
            for dir in self.dirs.iter().filter(|dir| dir.is_absolute()) {
                for folder in [""].iter().chain(app.folders) {
                    let paths = (0..10).map(|n| dir.join(folder).join(format!("{}{n}", app.endpoint)));
                    all.extend(paths.filter(|path| seen.insert(path.clone())).map(|path| Candidate { path, dir: dir.clone() }));
                }
            }
            all
        }

        pub async fn open(&self, app: &Known) -> Option<Stream> {
            for candidate in self.candidates(app) {
                if !self.is_ours(&candidate) {
                    continue;
                }
                let Ok(stream) = UnixStream::connect(&candidate.path).await else { continue };
                // The file may have been replaced since, so who answers counts too.
                if stream.peer_cred().is_ok_and(|peer| self.trusts(peer.uid())) {
                    return Some(Box::new(stream));
                }
            }
            None
        }

        /// Others can write to `/tmp`. So it has to be a socket of the user, and no link, not even a hard one: that could lead to
        /// a socket of another program of the user or of root. The same goes for the app's folders, where files could be swapped.
        fn is_ours(&self, Candidate { path, dir }: &Candidate) -> bool {
            let info = |path: &Path| fs::symlink_metadata(path).ok().filter(|info| self.trusts(info.uid()));
            info(path).is_some_and(|info| info.file_type().is_socket() && info.nlink() == 1)
                && path.ancestors().skip(1).take_while(|at| at != dir).all(|at| info(at).is_some_and(|info| info.is_dir()))
        }

        pub fn trusts(&self, uid: u32) -> bool {
            uid == self.user || uid == 0
        }
    }
}

#[cfg(windows)]
mod endpoints {
    use std::time::Duration;

    use tokio::net::windows::named_pipe::ClientOptions;

    use super::{Known, Stream};

    /// All instances of the pipe are taken; the app makes another one right away.
    const ERROR_PIPE_BUSY: i32 = 231;
    const RETRY: Duration = Duration::from_millis(50);

    #[derive(Clone, Debug)]
    pub struct Places {
        /// What the names of all pipes begin with.
        pub prefix: String,
    }

    impl Places {
        pub fn of_system() -> Self {
            Self { prefix: r"\\.\pipe\".into() }
        }

        pub async fn open(&self, app: &Known) -> Option<Stream> {
            loop {
                let mut busy = false;
                for n in 0..10 {
                    // By default the server can only learn who the user is, not act as them.
                    match ClientOptions::new().open(format!("{}{}{n}", self.prefix, app.endpoint)) {
                        Ok(pipe) => return Some(Box::new(pipe)),
                        Err(error) => busy |= error.raw_os_error() == Some(ERROR_PIPE_BUSY),
                    }
                }
                if !busy {
                    return None;
                }
                tokio::time::sleep(RETRY).await;
            }
        }
    }
}

#[cfg(test)]
#[path = "ext_ipc_tests.rs"]
mod tests;
