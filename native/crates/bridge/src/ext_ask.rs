//! What Baton itself has to ask the window while it does something for an extension. The extension neither words these
//! questions nor learns more than what comes of them.

use std::fmt;
use std::path::PathBuf;

use tokio::sync::{mpsc, oneshot};

use crate::ext::HostMsg;

#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// May it send requests to `origin`? `private`: a computer of the user's own network, or this one.
    /// Answered by `Deny`, `Once` (until it is stopped) or `Always`.
    Origin { origin: String, private: bool },
    /// The user types a password for the extension to use. `title` is what the extension calls it; with an `origin`
    /// it is only ever sent there. Answered by `Deny` or `Secret`.
    Secret { name: String, title: String, origin: Option<String> },
    /// The key of all saved passwords, from the key store of the system; `new` is to be saved there if it has none.
    /// Nothing to show. Answered by `Key`, or `Deny` when the key store can't be used.
    Key { new: Key },
    /// Where to save a file. `name` is the suggested file name. Answered by `Path` or `Deny`.
    SaveFile { name: String },
    /// Pick an existing file (or name a new one when `create` is true) for the extension to read, or read and change
    /// when `write` is true. Answered by `Path` or `Deny`.
    OpenFile { write: bool, create: bool },
    /// Pick an existing PEM certificate or key file for the extension to use for TLS connections (never read by the
    /// extension itself). Answered by `Path` or `Deny`.
    PemFile,
}

pub enum Answer {
    Deny,
    Once,
    Always,
    Secret(Secret),
    Key(Key),
    Path(PathBuf),
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Deny => f.write_str("Deny"),
            Self::Once => f.write_str("Once"),
            Self::Always => f.write_str("Always"),
            Self::Secret(secret) => f.debug_tuple("Secret").field(secret).finish(),
            Self::Key(key) => f.debug_tuple("Key").field(key).finish(),
            // Never put file paths from the user's computer in a log.
            Self::Path(_) => f.write_str("Path"),
        }
    }
}

/// A password. Never in a log.
#[derive(Clone, PartialEq)]
pub struct Secret(pub String);

#[derive(Clone, PartialEq)]
pub struct Key(pub [u8; 32]);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Secret")
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Key")
    }
}

/// An [`Ask`] on its way to the window.
pub(crate) struct Question {
    pub ext: String,
    pub run_id: u64,
    pub ask: Ask,
    pub reply: oneshot::Sender<Answer>,
}

/// Asks for one run of an extension.
#[derive(Clone)]
pub(crate) struct Asker {
    pub ext: String,
    pub run_id: u64,
    pub host_tx: mpsc::UnboundedSender<HostMsg>,
}

impl Asker {
    /// `Deny` too when the extension stops meanwhile.
    pub async fn ask(&self, ask: Ask) -> Answer {
        let (reply, answer) = oneshot::channel();
        let _ = self.host_tx.send(HostMsg::Ask(Question { ext: self.ext.clone(), run_id: self.run_id, ask, reply }));
        answer.await.unwrap_or(Answer::Deny)
    }

    /// One that answers by `answer`, for tests.
    #[cfg(test)]
    pub fn fake(mut answer: impl FnMut(Ask) -> Answer + Send + 'static) -> Self {
        let (host_tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(HostMsg::Ask(question)) = rx.recv().await {
                let _ = question.reply.send(answer(question.ask));
            }
        });
        Self { ext: "demo".into(), run_id: 1, host_tx }
    }
}
