//! What an extension offers to insert while the user types into a code of its page: `Code::complete` and
//! `baton.views.complete`.

use std::ops::Range;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::decorations::byte_of;

/// More of one answer are left out.
pub const MAX_COMPLETIONS: usize = 5_000;
/// Characters of a label, a detail.
const MAX_LABEL: usize = 500;
/// Characters of what is inserted, and of the explanation.
const MAX_WORDS: usize = 20_000;

/// The code that is being typed into.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompletedCode {
    pub view: String,
    pub key: String,
    pub params: Value,
    /// [`crate::page::Code::id`].
    pub id: String,
    /// Lines end with `\n`.
    pub text: String,
    /// Where the cursor is, in UTF-16 units.
    pub offset: usize,
}

/// What it is, shown beside the label if there is no `detail`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Text,
    Keyword,
    Function,
    Variable,
    Value,
    Type,
    Schema,
    Table,
    Column,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub label: String,
    pub kind: Kind,
    /// Beside the label, e.g. the type of a column.
    pub detail: Option<String>,
    /// Markdown about the chosen one.
    pub info: Option<String>,
    pub insert: String,
    /// Bytes of the text that was given; ends at the cursor.
    pub replaces: Range<usize>,
}

/// As scripts write it.
#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Label(String),
    Whole(Whole),
}

#[derive(Deserialize)]
struct Whole {
    label: String,
    #[serde(default)]
    kind: Option<Kind>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    info: Option<String>,
    #[serde(default)]
    insert: Option<String>,
    /// Where what is replaced starts, in UTF-16 units.
    #[serde(default)]
    from: Option<f64>,
}

/// Where the word that ends at the byte `cursor` starts.
pub fn word_start(text: &str, cursor: usize) -> usize {
    let word = |c: &char| c.is_alphanumeric() || matches!(c, '_' | '$');
    cursor - text[..cursor].chars().rev().take_while(word).map(char::len_utf8).sum::<usize>()
}

/// Reads the answer for `text` with the cursor at the byte `cursor`; also tells whether there were too many.
/// The error is for the extension's log.
pub fn read(reply: Value, text: &str, cursor: usize) -> Result<(Vec<Completion>, bool), String> {
    let entries = match reply {
        Value::Null => return Ok((Vec::new(), false)),
        Value::Array(entries) => entries,
        _ => return Err(t!("The completions must be a list.").into()),
    };
    let more = entries.len() > MAX_COMPLETIONS;
    let start = word_start(text, cursor);
    let mut found = Vec::with_capacity(entries.len().min(MAX_COMPLETIONS));
    for entry in entries.into_iter().take(MAX_COMPLETIONS) {
        let entry = serde_json::from_value(entry).map_err(|e| t!("A completion isn't in the right format: {e}", e))?;
        let one = match entry {
            Entry::Label(label) => Whole { label, kind: None, detail: None, info: None, insert: None, from: None },
            Entry::Whole(one) => one,
        };
        if one.label.trim().is_empty() {
            continue;
        }
        // A cast of a number that doesn't fit gives the nearest that does.
        let from = one.from.map_or(start, |from| byte_of(&text[..cursor], from as usize));
        let insert = one.insert.unwrap_or_else(|| one.label.clone()).replace("\r\n", "\n");
        found.push(Completion {
            label: one_line(&one.label),
            kind: one.kind.unwrap_or_default(),
            detail: one.detail.as_deref().map(one_line).filter(|detail| !detail.is_empty()),
            info: one.info.map(|info| info.chars().take(MAX_WORDS).collect()),
            insert: insert.chars().take(MAX_WORDS).collect(),
            replaces: from..cursor,
        });
    }
    Ok((found, more))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_LABEL).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_names_and_whole_ones() {
        let text = "select 가나.us from";
        let cursor = text.find(" from").unwrap();
        let (found, more) = read(
            json!([
                "users",
                { "label": "user\nname", "kind": "column", "detail": " text ", "info": "**x**", "insert": "\"user name\"", "from": 10 },
                { "label": " " },
                { "label": "all", "from": 0 },
                { "label": "far", "from": 99 },
                { "label": "low", "from": -1 },
            ]),
            text,
            cursor,
        )
        .unwrap();
        assert!(!more);
        assert_eq!(found.len(), 5);
        let users = &found[0];
        assert_eq!((users.insert.as_str(), users.kind, &text[users.replaces.clone()]), ("users", Kind::Text, "us"));
        let name = &found[1];
        assert_eq!((name.label.as_str(), name.insert.as_str(), name.kind), ("user name", "\"user name\"", Kind::Column));
        assert_eq!((name.detail.as_deref(), &text[name.replaces.clone()]), (Some("text"), "us"));
        assert_eq!((found[2].replaces.clone(), found[3].replaces.clone(), found[4].replaces.clone()), (0..cursor, cursor..cursor, 0..cursor));
    }

    #[test]
    fn refuses_wrong_answers_and_cuts_long_ones() {
        assert_eq!(read(Value::Null, "", 0), Ok((Vec::new(), false)));
        for wrong in [json!("a"), json!({}), json!([1]), json!([{ "insert": "a" }]), json!([{ "label": "a", "kind": "no" }])] {
            assert!(read(wrong.clone(), "", 0).is_err(), "{wrong}");
        }
        let (found, more) = read(vec!["a"; MAX_COMPLETIONS + 1].into(), "", 0).unwrap();
        assert!(more && found.len() == MAX_COMPLETIONS);
    }
}
