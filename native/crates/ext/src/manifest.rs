//! What an extension with code says about itself: `contributes.code`, `.views` and `.commands`.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::decorations::DecoratorSpec;
use crate::permissions::Permissions;
use crate::settings::{self, SettingSpec};

/// The version of the interface this Baton offers.
pub const API: u32 = 1;

const MAX_VIEWS: usize = 16;
const MAX_COMMANDS: usize = 100;
const MAX_DECORATORS: usize = 8;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct CodeSpec {
    pub api: u32,
    /// The script's path in the extension's folder.
    pub main: String,
    /// What it asks for; see there what it gets.
    #[serde(default)]
    pub permissions: Permissions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Place {
    /// In the side bar, with an icon of its own.
    #[default]
    Side,
    /// A tab beside files and conversations; there can be several of one view.
    Tab,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct ViewSpec {
    pub id: String,
    pub title: String,
    /// One of Baton's icon names, such as `list-checks`.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub place: Place,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct CommandSpec {
    pub id: String,
    pub title: String,
}

/// All of it, checked. An extension starts when one of its views is shown or one of its commands is run.
#[derive(Clone, Debug, PartialEq)]
pub struct Contributions {
    pub code: CodeSpec,
    pub views: Vec<ViewSpec>,
    /// Those the command palette lists; buttons and rows may use others.
    pub commands: Vec<CommandSpec>,
    /// What it paints in the editor.
    pub decorations: Vec<DecoratorSpec>,
    pub settings: Vec<SettingSpec>,
}

impl Contributions {
    /// `None` for an extension without code. The error is for the user.
    pub fn read(contributes: &Map<String, Value>) -> Result<Option<Self>, String> {
        let Some(code) = contributes.get("code") else { return Ok(None) };
        let code: CodeSpec = serde_json::from_value(code.clone()).map_err(|e| t!("Couldn't read contributes.code: {e}", e))?;
        if code.api == 0 || code.api > API {
            return Err(t!("This extension needs a newer version of Baton.").into());
        }
        let list = |key: &str| contributes.get(key).cloned().unwrap_or_else(|| Value::Array(Vec::new()));
        let views: Vec<ViewSpec> =
            serde_json::from_value(list("views")).map_err(|e| t!("Couldn't read contributes.views: {e}", e))?;
        let commands: Vec<CommandSpec> =
            serde_json::from_value(list("commands")).map_err(|e| t!("Couldn't read contributes.commands: {e}", e))?;
        let decorations: Vec<DecoratorSpec> =
            serde_json::from_value(list("decorations")).map_err(|e| t!("Couldn't read contributes.decorations: {e}", e))?;
        if decorations.len() > MAX_DECORATORS || !unique_ids(decorations.iter().map(|one| one.id.as_str())) {
            return Err(t!("The extension's contributes.decorations isn't valid.").into());
        }
        if views.len() > MAX_VIEWS || commands.len() > MAX_COMMANDS {
            return Err(t!("The extension adds too many views or commands.").into());
        }
        if !unique_ids(views.iter().map(|view| view.id.as_str())) || !unique_ids(commands.iter().map(|command| command.id.as_str()))
        {
            return Err(t!("A view or command id of the extension isn't valid.").into());
        }
        Ok(Some(Self { code, views, commands, decorations, settings: settings::read(list("settings"))? }))
    }
}

/// Whether all are valid and none is there twice.
fn unique_ids<'a>(mut ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    ids.all(|id| valid_id(id) && seen.insert(id))
}

/// Letters, digits, `.`, `-` and `_`; not a path and without `/`, which separates it from the extension's id.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(value: Value) -> Result<Option<Contributions>, String> {
        Contributions::read(value.as_object().unwrap())
    }

    #[test]
    fn reads_code_views_and_commands() {
        assert_eq!(read(json!({ "themes": [] })), Ok(None));
        let read_one = read(json!({
            "code": { "api": 1, "main": "main.js", "later": true },
            "views": [{ "id": "todos", "title": "TODO", "icon": "list-checks" }, { "id": "one", "title": "하나", "place": "tab" }],
            "commands": [{ "id": "todos.refresh", "title": "새로고침" }],
        }));
        let found = read_one.unwrap().unwrap();
        assert_eq!((found.views[0].place, found.views[1].place), (Place::Side, Place::Tab));
        assert_eq!(found.commands[0].id, "todos.refresh");
    }

    #[test]
    fn reads_decorations() {
        let with = |decorations: Value| read(json!({ "code": { "api": 1, "main": "main.js" }, "decorations": decorations }));
        let one = |id: &str| json!({ "id": id, "title": "Colors" });
        let found = with(json!([one("indent"), one("b.2")])).unwrap().unwrap().decorations;
        assert_eq!(found[0], DecoratorSpec { id: "indent".into(), title: "Colors".into() });
        assert_eq!(found[1].id, "b.2");
        assert!(read(json!({ "code": { "api": 1, "main": "main.js" } })).unwrap().unwrap().decorations.is_empty());

        let many = |count: usize| (0..count).map(|i| one(&format!("d{i}"))).collect::<Value>();
        assert_eq!(with(many(8)).unwrap().unwrap().decorations.len(), 8);
        assert!(with(many(9)).is_err());
        for id in ["", "a/b", "한글", "a b"] {
            assert!(with(json!([one(id)])).is_err(), "{id}");
        }
        assert!(with(json!([one("a"), one("a")])).is_err());
        assert!(with(json!([{ "id": "a" }])).is_err() && with(json!("a")).is_err());
    }

    #[test]
    fn refuses_a_newer_interface_and_bad_ids() {
        assert!(read(json!({ "code": { "api": 2, "main": "main.js" } })).is_err());
        assert!(read(json!({ "code": { "api": 1 } })).is_err());
        for id in ["", "a/b", "한글", "a b"] {
            let views = json!([{ "id": id, "title": "x" }]);
            assert!(read(json!({ "code": { "api": 1, "main": "main.js" }, "views": views })).is_err(), "{id}");
        }
        let twice = json!([{ "id": "a", "title": "x" }, { "id": "a", "title": "y" }]);
        assert!(read(json!({ "code": { "api": 1, "main": "main.js" }, "commands": twice })).is_err());
    }
}
