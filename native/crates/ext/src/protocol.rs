//! The messages between Baton and the helper process, one JSON object per line.
//!
//! The helper only runs scripts. Whether an extension may do something is decided by Baton, for each
//! [`ToApp::Request`]: the helper is not trusted.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A longer line ends the connection.
pub const MAX_LINE: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToHost {
    /// Runs the script in an engine of its own. Starting one that runs restarts it.
    /// `settings`: the value of every one in `contributes.settings`.
    Start {
        ext: String,
        script: String,
        folder: Option<Folder>,
        #[serde(default)]
        settings: Map<String, Value>,
    },
    Stop { ext: String },
    /// Another folder was opened, or none.
    Folder { ext: String, folder: Option<Folder> },
    /// Something happened that the extension may know of: `files.changed` (no data), `editor.changed` (what
    /// `editor.active` answers), `settings.changed` (the value of every setting), `view.closed` (a tab of its own: `{ view, key, params, values }`)
    /// or `server.request` (a request to a web server of its own). Baton checks the permission before sending it.
    Event { ext: String, name: String, data: Value },
    /// Answered by [`ToApp::Reply`] with the same id.
    Call { id: u64, ext: String, call: Call },
    /// The answer to a [`ToApp::Request`].
    Reply { id: u64, result: Result<Value, String> },
}

/// All that an extension without permissions learns about the folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub name: String,
}

/// In UTF-16 units of the code's text in `values`. Nothing is selected when `start` is `end`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub start: usize,
    pub end: usize,
    /// Where the cursor is: `start` or `end`.
    pub cursor: usize,
}

/// The cell the user changed in a table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CellEdit {
    pub row: String,
    pub column: usize,
    pub value: Option<String>,
    pub old: crate::page::Cell,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Call {
    /// What the view shows now; the reply is a [`crate::page::Page`]. `key` and `params`: see [`crate::page::OpenView`].
    View { view: String, key: String, params: Value },
    /// `values`: what is in the fields of the page it was started from, by their ids.
    Command {
        command: String,
        args: Value,
        #[serde(default)]
        values: Map<String, Value>,
        /// What is selected in the codes of that page, by their ids.
        #[serde(default)]
        selections: BTreeMap<String, Selection>,
        /// The cell the user changed in a table, only for its `edit` command.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<CellEdit>,
    },
    /// What could be typed next in a code of a page; the reply is read by [`crate::completions::read`].
    Complete { completer: String, code: crate::completions::CompletedCode },
    /// What to paint in a file that is shown; the reply is a list of [`crate::decorations::Decoration`].
    /// `file`: [`crate::decorations::DecoratedFile`].
    Decorate { decorator: String, file: crate::decorations::DecoratedFile },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ToApp {
    /// The script ran to its end; calls are answered from now on.
    Started { ext: String },
    /// It ended without being asked to; `error` is for the user and the log.
    Stopped { ext: String, error: String },
    Reply { id: u64, result: Result<Value, String> },
    /// The script asks Baton for something, e.g. `ui.toast`; answered by [`ToHost::Reply`].
    Request { id: u64, ext: String, method: String, params: Value },
    Log { ext: String, level: Level, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Info,
    Warn,
    Error,
}
