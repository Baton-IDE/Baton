//! What Baton itself has to ask the window while it does something for an extension. The extension neither words these
//! questions nor learns more than what comes of them.

use std::fmt;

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
}

#[derive(Debug)]
pub enum Answer {
    Deny,
    Once,
    Always,
    Secret(Secret),
    Key(Key),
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
