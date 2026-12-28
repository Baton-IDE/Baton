<p align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="112" alt="Baton logo">
</p>

<h1 align="center">Baton</h1>

<p align="center">One workspace for all your coding agents.</p>

<p align="center">
  <a href="https://github.com/Baton-IDE/Baton/releases/latest">Download</a> ·
  <a href="https://github.com/Baton-IDE/extensions">Extensions</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="README.ko.md">한국어</a>
</p>

Baton is a desktop app that runs Claude Code, Codex, Antigravity and DeepSeek side by side, with an editor, Git and terminals around them. It's a native app written in Rust with [GPUI](https://www.gpui.rs), and talks to the agents over the [Agent Client Protocol](https://agentclientprotocol.com).

> [!NOTE]
> Baton is an independent open-source project. It is not an official product of Anthropic, OpenAI, Google or DeepSeek, and is not affiliated with or endorsed by them. You use each agent with your own account, under its provider's terms.

## Features

**Agents**

- Run several conversations at once, each with its own agent, model and options.
- **Agent mode**: a lead agent splits the work and hands it to a team you choose. Tasks that change files each run in their own Git worktree, and Baton merges the results back.
- Use more than one account where the agent supports it, and see how much of your usage limits is left.
- Share one set of MCP servers between all agents.

**Workspace**

- Code editor with split panes, and language servers for completion, go to definition, rename and problems.
- Git panel with diffs, commit graph and branches.
- Search and replace across the folder, and a history of edits by you and your agents.
- Terminals, and a run button for files and your own commands.

**Extensions**

- Install themes, file icons, languages and language servers from inside the app.
- Write your own extensions in JavaScript; the [extension guide](native/crates/ext/GUIDE.md) shows how. They run in a sandbox, can't start programs on your computer, and ask before they get access to anything.
- The app is in English; other languages, such as Korean, are installed as language packs.

## Install

Get the file for your system from the [latest release](https://github.com/Baton-IDE/Baton/releases/latest):

| System | File |
| --- | --- |
| macOS 11 or later (Apple Silicon) | `Baton_<version>_aarch64.dmg` |
| Windows (x64) | `Baton_<version>_x64-setup.exe` |
| Linux (x64) | `Baton_<version>_amd64.AppImage` |
| Debian, Ubuntu (x64) | `Baton_<version>_amd64.deb` |
| Arch, CachyOS (x64) | `PKGBUILD`, then `makepkg -si` |

Baton tells you when there's a new version and can install it for you. The `.deb` and Arch packages only tell you.

The app isn't signed with an Apple or Microsoft certificate yet, so your system may warn you the first time:

- **macOS**: close the message, then choose **Open Anyway** in **System Settings → Privacy & Security**.
- **Windows**: choose **More info → Run anyway**.

### What the agents need

| Agent | Needs |
| --- | --- |
| Claude Code, Codex | [Node.js](https://nodejs.org) (Baton starts their ACP adapters with `npx`) |
| Antigravity | The Antigravity CLI (`agy`) |
| DeepSeek | The `dsh` CLI, installed with npm |

Then open a folder, pick an agent, and sign in when it asks.

## Build from source

You need Rust 1.100.1 or later. On Linux, also install the packages listed in [CONTRIBUTING.md](CONTRIBUTING.md#set-up).

```sh
git clone https://github.com/Baton-IDE/Baton.git
cd Baton/native
cargo run --release
```

This builds **Baton Preview**, which keeps its settings and conversations where the released app does. To try it without touching them, set `BATON_NATIVE_HOME` to an empty folder.

## Contributing

Bug reports, ideas and pull requests are welcome; start with [CONTRIBUTING.md](CONTRIBUTING.md). Themes, languages and translations live in [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions).

## License

[Apache License 2.0](LICENSE). The licenses of the libraries and fonts Baton uses are listed in the app under **Settings → About**.

Product names and trademarks belong to their owners.
