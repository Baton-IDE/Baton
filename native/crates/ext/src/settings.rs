//! What the user can set on an extension's page: `contributes.settings` and `baton.settings`.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Map, Number, Value};

use crate::manifest::valid_id;

const MAX_SETTINGS: usize = 50;
const MAX_OPTIONS: usize = 100;
/// Characters of a title, a description, a label.
const MAX_WORDS: usize = 500;
/// Characters of a text the user can type.
pub const MAX_TEXT: usize = 10_000;

/// An entry of `contributes.settings`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SettingSpec {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(flatten)]
    pub kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Boolean {
        default: bool,
    },
    Number {
        default: f64,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    String {
        #[serde(default)]
        default: String,
        #[serde(default)]
        placeholder: Option<String>,
    },
    Select {
        /// The value of one of the options.
        default: String,
        options: Vec<Choice>,
    },
    /// `#rrggbb`, or `#rrggbbaa` where the default has it too.
    Color {
        default: String,
    },
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Choice {
    pub value: String,
    pub label: String,
}

impl SettingSpec {
    pub fn default(&self) -> Value {
        match &self.kind {
            Kind::Boolean { default } => Value::Bool(*default),
            Kind::Number { default, .. } => number(*default),
            Kind::String { default, .. } | Kind::Select { default, .. } | Kind::Color { default } => default.clone().into(),
        }
    }

    /// `value` as it is kept, or nothing if it isn't one for this setting.
    pub fn accept(&self, value: &Value) -> Option<Value> {
        match &self.kind {
            Kind::Boolean { .. } => value.as_bool().map(Value::Bool),
            Kind::Number { min, max, .. } => value
                .as_f64()
                .filter(|value| value.is_finite() && min.is_none_or(|min| *value >= min) && max.is_none_or(|max| *value <= max))
                .map(number),
            Kind::String { .. } => value.as_str().filter(|text| text.chars().count() <= MAX_TEXT).map(Value::from),
            Kind::Select { options, .. } => value.as_str().filter(|value| options.iter().any(|one| one.value == *value)).map(Value::from),
            Kind::Color { default } => {
                value.as_str().filter(|color| is_color(color) && color.len() <= default.len()).map(|color| color.to_lowercase().into())
            }
        }
    }

    fn valid(&self) -> bool {
        let short = |text: &str| text.chars().count() <= MAX_WORDS;
        let fits = match &self.kind {
            Kind::Select { options, .. } => {
                options.len() <= MAX_OPTIONS && options.iter().all(|one| short(&one.value) && short(&one.label))
            }
            Kind::String { placeholder, .. } => placeholder.as_deref().is_none_or(short),
            _ => true,
        };
        fits && !self.title.is_empty() && short(&self.title) && self.description.as_deref().is_none_or(short) && self.accept(&self.default()).is_some()
    }
}

/// Whole numbers without a point, as scripts write them.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9e15 { (value as i64).into() } else { Number::from_f64(value).map_or(Value::Null, Value::Number) }
}

fn is_color(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|digits| matches!(digits.len(), 6 | 8) && digits.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The error is for the user.
pub fn read(list: Value) -> Result<Vec<SettingSpec>, String> {
    let specs: Vec<SettingSpec> = serde_json::from_value(list).map_err(|e| t!("Couldn't read contributes.settings: {e}", e))?;
    if specs.len() > MAX_SETTINGS {
        return Err(t!("The extension adds too many settings.").into());
    }
    let mut seen = HashSet::new();
    if let Some(wrong) = specs.iter().find(|spec| !valid_id(&spec.id) || !spec.valid() || !seen.insert(&spec.id)) {
        return Err(t!("A setting of the extension isn't valid: {id}", id = wrong.id));
    }
    Ok(specs)
}

/// The value of every setting: what is kept where it still fits, else the default.
pub fn resolve(specs: &[SettingSpec], kept: &Map<String, Value>) -> Map<String, Value> {
    let value = |spec: &SettingSpec| kept.get(&spec.id).and_then(|value| spec.accept(value)).unwrap_or_else(|| spec.default());
    specs.iter().map(|spec| (spec.id.clone(), value(spec))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_and_resolves() {
        let specs = read(json!([
            { "id": "on", "title": "On", "type": "boolean", "default": true },
            { "id": "size", "title": "Size", "type": "number", "default": 4, "min": 1, "max": 8 },
            { "id": "name", "title": "Name", "description": "Yours", "type": "string" },
            { "id": "mode", "title": "Mode", "type": "select", "default": "a", "options": [{ "value": "a", "label": "A" }, { "value": "b", "label": "B" }] },
            { "id": "color", "title": "Color", "type": "color", "default": "#FF0000" },
            { "id": "clear", "title": "Color", "type": "color", "default": "#ff000080" },
        ]))
        .unwrap();
        let all = |kept: Value| Value::Object(resolve(&specs, kept.as_object().unwrap()));
        let defaults = json!({ "on": true, "size": 4, "name": "", "mode": "a", "color": "#FF0000", "clear": "#ff000080" });
        assert_eq!(all(json!({})), defaults);
        let set = json!({ "on": false, "size": 2.5, "name": "x", "mode": "b", "color": "#00ff00", "clear": "#00ff0011" });
        assert_eq!(all(set.clone()), set);
        // What doesn't fit (any more).
        let wrong = json!({ "on": 1, "size": 9, "name": null, "mode": "c", "color": "#00ff0011", "clear": "red", "gone": 1 });
        assert_eq!(all(wrong), defaults);
    }

    #[test]
    fn refuses_wrong_ones() {
        let one = json!({ "id": "a", "title": "A", "type": "boolean", "default": true });
        assert!(read(json!([one])).is_ok());
        for wrong in [
            json!([one, one]),
            json!([{ "id": "a/b", "title": "A", "type": "boolean", "default": true }]),
            json!([{ "id": "a", "title": "", "type": "boolean", "default": true }]),
            json!([{ "id": "a", "title": "A", "type": "boolean" }]),
            json!([{ "id": "a", "title": "A", "type": "date", "default": "" }]),
            json!([{ "id": "a", "title": "A", "type": "number", "default": 9, "max": 8 }]),
            json!([{ "id": "a", "title": "A", "type": "select", "default": "x", "options": [] }]),
            json!([{ "id": "a", "title": "A", "type": "color", "default": "red" }]),
        ] {
            assert!(read(wrong.clone()).is_err(), "{wrong}");
        }
    }
}
