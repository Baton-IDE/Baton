# Contributing to Baton

Thanks for helping! Issues and pull requests are fine in English or Korean. 한국어로 쓰셔도 돼요.

## Where things go

| What | Where |
| --- | --- |
| Bugs and ideas for the app | [Issues](https://github.com/Baton-IDE/Baton/issues) here |
| Themes, file icons, languages, language servers | [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions) |
| Translations of the app | A language pack in [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions); see [Translating Baton](native/locales/README.md) |
| Your own extension with code | See the [extension guide](native/crates/ext/GUIDE.md) (Korean). You can load it from a folder; the public registry doesn't take extensions with code yet |

**Bugs**: tell us your system, the Baton version (**Settings → About**), the agent, what you did, and what happened. Remove tokens, account names and private code from logs and screenshots.

**Security problems**: please don't open a public issue with the details. If the repository's **Security** tab offers **Report a vulnerability**, use that; otherwise open an issue that only asks for a private way to reach us.

**Larger changes**: open an issue first, so we can agree on the direction before you spend time on it.

## The code

| Folder | What it is |
| --- | --- |
| `native/` | The app: a GPUI front end and its crates |
| `src-tauri/crates/core/` | The backend the app uses: agents, tasks, Git, files, terminals |
| `src-tauri/crates/i18n/` | The texts of the app |
| `src/`, the rest of `src-tauri/` | The old Tauri app (0.2.x). Retired; please don't add features here |
| `scripts/`, `packaging/` | Release and packaging tools |

[AGENTS.md](AGENTS.md) describes every module, and is also what coding agents read. Update it when you add, move or remove files.

## Set up

You need Rust 1.100.1 or later. Node.js 22 is needed for the scripts and for the checks of the old app.

On Debian or Ubuntu, also install:

```sh
sudo apt-get install pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libx11-xcb-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan1
```

Run the app with an empty data folder, so that it doesn't touch your own settings and conversations:

```sh
cd native
BATON_NATIVE_HOME=$(mktemp -d) cargo run --release
BATON_NATIVE_HOME=$(mktemp -d) cargo run --release -- --demo   # example data, no agents
```

In PowerShell, set `$env:BATON_NATIVE_HOME` to an empty folder first. Conversations are saved in the `.baton` folder of the project you open, so try changes on a project you can spare.

## Before you open a pull request

Run what applies to your change:

```sh
# native/ or the core changed
cd native
BATON_NATIVE_HOME=$(mktemp -d) cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets

# src-tauri/ changed
cd src-tauri
cargo test --locked --workspace

# scripts/ or src/ changed
npm ci
npm run typecheck
npm test
npm run build
```

GitHub runs the `src-tauri` and npm checks on every pull request, but not the `native` ones yet, so please run those yourself.

- Keep a pull request to one thing, and don't reformat unrelated code.
- Add a test when you fix a bug or add logic. Tests must not open real projects or conversations.
- For changes you can see, add a screenshot. Say which systems you tried it on.
- **Texts** in the app are written in English through `t!`, `tn!` or `tc!`. Run `npm run texts` after changing one.
- **Colors and sizes** come from the theme (`native/src/theme.rs`); see [native/UI.md](native/UI.md) (Korean).
- **New dependencies** need a good reason, an exact version, and a release that is at least two weeks old. Run `npm run licenses` afterwards.
- Extensions must not be able to start programs on the user's computer. Changes that weaken this or the permission questions won't be merged.

You may use coding agents, but read and test what they write: you're responsible for what you send.

## License

By contributing, you agree that your contribution is licensed under the [Apache License 2.0](LICENSE). Only send code and assets you have the right to share, and say where anything you copied comes from.
