//! Extensions with code (`extensions/DESIGN.md`). Their JavaScript runs in a helper process, without
//! any way out but the messages of [`protocol`]; they send data ([`page`]) and Baton draws it.

#[macro_use]
extern crate baton_i18n;

pub mod completions;
pub mod decorations;
pub mod host;
pub mod manifest;
pub mod origin;
pub mod page;
pub mod permissions;
pub mod protocol;
pub mod settings;
pub mod template;
