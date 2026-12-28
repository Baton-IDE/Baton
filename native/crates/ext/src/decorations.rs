//! What an extension paints behind the text of a file: `contributes.decorations` and `baton.editor.decorate`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Longer files aren't given to extensions.
pub const MAX_TEXT: usize = 1024 * 1024;
/// More of one decorator in one file are left out.
pub const MAX_DECORATIONS: usize = 20_000;

/// An entry of `contributes.decorations`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DecoratorSpec {
    pub id: String,
    pub title: String,
}

/// A file as the editor shows it, with changes that aren't saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecoratedFile {
    /// From the open folder, with `/`.
    pub path: String,
    /// As `editor.active` tells it.
    pub language: Option<String>,
    /// Lines end with `\n`.
    pub text: String,
    /// Columns of one level of indentation.
    pub tab_size: usize,
    pub insert_spaces: bool,
}

/// `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub rgba: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Fill,
    Frame,
}

/// Part of one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoration {
    /// Bytes of the text that was given.
    pub range: std::ops::Range<usize>,
    pub light: Color,
    pub dark: Color,
    pub style: Style,
}

/// As scripts write it.
#[derive(Deserialize)]
struct Entry {
    line: f64,
    start: f64,
    end: f64,
    color: ColorEntry,
    #[serde(default)]
    style: StyleEntry,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ColorEntry {
    Both(String),
    Each { light: String, dark: String },
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StyleEntry {
    #[default]
    Fill,
    Frame,
}

/// Reads the reply for `text`. Entries of no length or outside of the text are left out, and so are those after
/// [`MAX_DECORATIONS`]; the second value tells whether there were any of those. An entry of another shape is an error.
/// Slow for a large file: not for the window's thread.
pub fn read(reply: Value, text: &str) -> Result<(Vec<Decoration>, bool), String> {
    let entries = match reply {
        Value::Null => return Ok((Vec::new(), false)),
        Value::Array(entries) => entries,
        _ => return Err(t!("The decorations must be a list.").into()),
    };
    let more = entries.len() > MAX_DECORATIONS;
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in text.split('\n') {
        lines.push((offset, line));
        offset += line.len() + 1;
    }
    let mut found = Vec::with_capacity(entries.len().min(MAX_DECORATIONS));
    for entry in entries.into_iter().take(MAX_DECORATIONS) {
        let entry: Entry = serde_json::from_value(entry).map_err(|e| t!("A decoration isn't in the right format: {e}", e))?;
        let (light, dark) = match &entry.color {
            ColorEntry::Both(color) => (color_of(color)?, color_of(color)?),
            ColorEntry::Each { light, dark } => (color_of(light)?, color_of(dark)?),
        };
        // Casts of numbers that don't fit give the nearest that does.
        let Some(&(offset, line)) = (entry.line as usize).checked_sub(1).and_then(|line| lines.get(line)) else { continue };
        let range = byte_of(line, entry.start as usize)..byte_of(line, entry.end as usize);
        if range.is_empty() {
            continue;
        }
        let style = match entry.style {
            StyleEntry::Fill => Style::Fill,
            StyleEntry::Frame => Style::Frame,
        };
        found.push(Decoration { range: offset + range.start..offset + range.end, light, dark, style });
    }
    Ok((found, more))
}

/// Where the UTF-16 column `column` is in `line`, at most its end; a column inside of a character is its start.
pub(crate) fn byte_of(line: &str, column: usize) -> usize {
    let mut at = 0;
    for (byte, c) in line.char_indices() {
        at += c.len_utf16();
        if at > column {
            return byte;
        }
    }
    line.len()
}

fn color_of(text: &str) -> Result<Color, String> {
    let digits = text.strip_prefix('#').filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()));
    let value = digits.and_then(|digits| Some((u32::from_str_radix(digits, 16).ok()?, digits.len())));
    match value {
        Some((rgb, 6)) => Ok(Color { rgba: rgb << 8 | 0xff }),
        Some((rgba, 8)) => Ok(Color { rgba }),
        _ => Err(t!("A color must look like #rrggbb or #rrggbbaa.").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(line: i64, start: i64, end: i64) -> Value {
        json!({ "line": line, "start": start, "end": end, "color": "#ff000080" })
    }

    fn ranges(reply: Value, text: &str) -> Vec<std::ops::Range<usize>> {
        read(reply, text).unwrap().0.into_iter().map(|one| one.range).collect()
    }

    #[test]
    fn columns_are_those_of_javascript() {
        let text = "가😀b\n\tx\n";
        assert_eq!(ranges(json!([one(1, 0, 1), one(1, 1, 3), one(1, 3, 4), one(2, 0, 1)]), text), [0..3, 3..7, 7..8, 9..10]);
        // Inside of a character, past the end, and what isn't there.
        assert_eq!(ranges(json!([one(1, 2, 99), one(1, 3, 99)]), text), [3..8, 7..8]);
        assert_eq!(ranges(json!([one(0, 0, 1), one(-1, 0, 1), one(9, 0, 1), one(2, 1, 1), one(2, 2, 0), one(3, 0, 5)]), text), []);
        assert_eq!(read(Value::Null, text), Ok((Vec::new(), false)));
    }

    #[test]
    fn colors_and_styles() {
        let reply = json!([
            { "line": 1, "start": 0, "end": 1, "color": { "light": "#112233", "dark": "#44556677" }, "style": "frame" },
            { "line": 1, "start": 0, "end": 1, "color": "#ABCDEF" },
        ]);
        let (found, _) = read(reply, "abc").unwrap();
        assert_eq!((found[0].light.rgba, found[0].dark.rgba, found[0].style), (0x1122_33ff, 0x4455_6677, Style::Frame));
        assert_eq!((found[1].light, found[1].dark.rgba, found[1].style), (found[1].dark, 0xabcd_efff, Style::Fill));
        for color in ["red", "#12", "#+12345", "#가나", ""] {
            assert!(read(json!([{ "line": 1, "start": 0, "end": 1, "color": color }]), "abc").is_err(), "{color}");
        }
        assert!(read(json!([{ "line": 1 }]), "abc").is_err() && read(json!("x"), "abc").is_err());
    }

    #[test]
    fn too_many_are_cut() {
        let (found, more) = read(json!(vec![one(1, 0, 1); MAX_DECORATIONS + 1]), "abc").unwrap();
        assert_eq!((found.len(), more), (MAX_DECORATIONS, true));
    }
}
