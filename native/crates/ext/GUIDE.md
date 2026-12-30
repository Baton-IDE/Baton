# Making Baton extensions

[한국어](GUIDE.ko.md)

With one manifest file and one JavaScript file, you can add views and commands to Baton. You can follow this guide without ever having seen Baton's code.
All the types and their descriptions are in [`baton.d.ts`](types/baton.d.ts), which also comes with every new extension folder.

> This feature is still being built, so the format may change. While you make an extension, you load it from a folder on your computer. To share it with others, see [Publishing](#publishing).

## What you can add

- **Sidebar views**: you get an icon on the left, like Files and Search. A click on it shows a [view](#views) such as a list, a form or a table.
- **Tab views**: they open in the main area, like a file. You can open the same view in several tabs.
- **Commands**: they run from buttons, rows, menus and the command palette.
- From those, you can store values, show notices and dialogs, and open a file of the folder in the editor.
- If the user [allows](#permissions) it, you can also read and change the folder's files, read the Git log and the edit history, know which file is open, [send web requests](#web-requests-and-passwords), [connect to a server directly](#connecting-to-a-server-directly-sockets), [open a web server on this computer](#local-web-server) and [connect to apps on this computer](#connecting-to-apps-on-this-computer).

An extension **only returns what to show, as data**, and Baton draws it. So there is no HTML or CSS, and your extension fits Baton in every theme.

## Quick start

1. Run **New extension…** from the command palette (`⌘⇧P` on macOS, `Ctrl+Shift+P` elsewhere) and choose a name and a folder. Baton creates an example that keeps notes.
2. Click the new icon in the sidebar and add a note.
3. Change `main.js` in that folder and save it. About 1 second later, the extension starts again with your change. You don't need a build.

To load a folder you already have, use the **+** button at the top of the **Extensions** tab, or **Load from folder…** in the command palette. Choose the folder that has `extension.json` directly inside it.

Baton installs a copy of the folder, and copies it again when the folder changes.

- Names that start with `.`, `node_modules`, links and files over 1 MB are not copied.
- If your changed `extension.json` has an error, or the start file is missing, Baton tells you why and keeps the last working extension.
- **Remove from list** does not delete your folder.
- When the Baton window is completely covered by other windows, Baton stops checking the folder. It loads your changes as soon as the window is visible again.
- If you change the `id` after loading, load the folder again and remove the old one from the list.

### The smallest extension

Two files are enough. `extension.json`:

```json
{
  "id": "hello",
  "name": "Hello",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "main", "title": "Hello", "icon": "heart" }]
  }
}
```

`main.js`:

```js
baton.views.provide("main", () => ({
  body: { type: "message", text: `You opened the folder ${baton.workspace.name}.` },
}));
```

## extension.json

```json
{
  "id": "my-notes",
  "name": "My notes",
  "version": "0.1.0",
  "description": "Keeps notes for each folder you open.",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [
      { "id": "notes", "title": "Notes", "icon": "file-text", "place": "side" },
      { "id": "detail", "title": "View note", "place": "tab" }
    ],
    "commands": [{ "id": "add", "title": "Add note" }]
  }
}
```

| Field | Meaning |
| --- | --- |
| `id` | The name that identifies your extension. Lowercase English letters, digits and `-`, up to 64 characters. It may differ from the folder's name. |
| `name`, `version` | The name and version (`1.2.3`) that are shown. These and `id` are required. |
| `description`, `publisher`, `author`, `license`, `homepage` | About your extension. Optional. |
| `baton` | The lowest Baton version you need. An older Baton does not install the extension. Optional. |
| `contributes.code.api` | The version of the interface your extension uses. Only `1` exists for now. |
| `contributes.code.main` | The start file: its path from the extension folder, with `/` between the parts. Example: `dist/main.js` |
| `contributes.code.permissions` | The [permissions](#permissions) your extension requests. Optional. |
| `contributes.views` | Views. Up to 16. |
| `views[].place` | `side` (sidebar, the default) or `tab` (a tab in the main area). |
| `views[].icon` | An [icon name](#icon-names). `blocks` if you leave it out. |
| `contributes.decorations` | Features that [paint the editor](#painting-the-editor). Up to 8. |
| `contributes.settings` | [Settings](#settings) the user can change on the extension's page. Up to 50. |
| `contributes.commands` | Commands shown in the command palette. Up to 100. You don't need to list commands that only buttons use. |

The `id` of a view or a command is made of English letters, digits, `.`, `-` and `_`, up to 64 characters. It must be unique among views, and among commands.

## When an extension starts and stops

An extension does not start when you start Baton. It starts **when one of its views is first shown, when one of its commands first runs, or when a [file it paints](#painting-the-editor) is first shown** (with the [`background` permission](#working-while-its-views-are-closed), it starts by itself). At that moment, Baton runs `main.js` once from top to bottom.
Register your views and commands right then. An extension's views are only shown when a folder is open.

```js
// Good: registers right away, while the file runs.
baton.commands.on("hello", () => baton.ui.toast("Hello!"));
```

Once started, it stays on even when its views are hidden. It stops when the extension is turned off, removed, updated or reloaded after you save, and when Baton closes. When it stops, values held in variables
are gone, so put what must stay in [storage](#storing-values).

If an extension goes over a [limit](#limits), Baton stops that extension only, and shows the reason and a **Restart** button in its view. If it stops three times within 5 minutes, it does not start again by itself.
It starts again when you change the code and save, or click **Restart**.

### Working while its views are closed

An extension that is allowed the `background` [permission](#permissions) **starts by itself**, without anyone opening a view.

- It starts about 3 seconds after you start Baton. If it is installed, turned on or updated after that, or the user turns this permission on, it starts right away.
- If it stops because of an error or a limit, it starts again after 5 seconds. After three stops within 5 minutes, Baton gives up. If the start file can't be read, Baton does not try again.
- If the user turns this permission off, an extension with no visible view stops, and starts the next time it is needed.
- It stops when you close Baton. No extension runs without Baton.

Request it **only if your extension has work to do while its views are closed**, such as showing a Discord activity status or checking something regularly. An extension that loads its content when a view is opened
does not need it.

- It also starts when no folder is open. `baton.workspace.name` can be `null`, so do work that needs a folder [after a folder is opened](#when-the-folder-changes).
- Keep your timers slow. Checking once a minute is usually enough, and after a failed connection, wait before you try again.
- Make your extension work when a view is opened, even if the user does not allow this permission.

## Views

You register a view with `baton.views.provide(id, fn)`. Baton calls the function when the view is shown, when you call `refresh`, and when another folder is opened. It has to return within 30 seconds.

```js
let count = 0;
baton.views.provide("main", () => ({
  toolbar: [{ icon: "plus", label: "Add one", command: "more" }],
  body: { type: "message", text: `The count is ${count}.` },
}));
baton.commands.on("more", async () => {
  count += 1;
  await baton.views.refresh("main"); // The view only changes when you say that the value changed.
});
```

The function returns `{ title?, toolbar?, banner?, version?, body }`. `title` is the name of a tab, and the sidebar does not use it. `toolbar` is the
icon buttons at the top. `body.type` picks a list, a form, a table, code, Markdown and so on. [`banner`](#notice-at-the-top-banner) and
[`version`](#when-typed-values-change) are explained below.
Unknown fields are ignored. But if a known field has the wrong form (for example, a `tone` that does not exist), an error is shown instead of the view.

### Message: `type: "message"`

When there is nothing to show, this shows one line of text and one button in the middle.

```js
baton.views.provide("main", () => ({
  body: {
    type: "message",
    text: "There is nothing here yet.",
    button: { label: "Add", command: "add" },
  },
}));
```

### List: `type: "list"`

Put rows in `rows`, and collapsible sections in `sections`. If you give both, `rows` come first.

```js
baton.views.provide("main", () => ({
  body: {
    type: "list",
    rows: [{ id: "readme", file: "README.md", title: "README.md", open: { path: "README.md" } }],
    sections: [
      {
        id: "todo",
        title: "To do",
        rows: [
          { id: "t1", icon: "square", title: "Write the docs", subtitle: "This week", detail: "2 days" },
          { id: "t2", icon: "check", title: "Choose a name", tone: "muted" },
        ],
      },
      { id: "done", title: "Done", collapsed: true, rows: [] },
    ],
  },
}));
```

These are the fields of a row. Only `id` and `title` are required.

| Field | Meaning |
| --- | --- |
| `id` | A value that is unique within the view. Use a value that does not change, not a position number, so that the selection and the collapsed state stay when the view is drawn again. |
| `title` | The title. |
| `subtitle` | Shown faintly after the title. |
| `detail` | Shown faintly at the right end. |
| `icon` | An icon name. |
| `file` | A file path. The icon of that file type is shown instead of `icon`. |
| `tone` | The meaning of the color of the title and icon: `normal`, `muted`, `accent`, `ok`, `warn`, `danger` |
| `tooltip` | A description shown on hover. |
| `actions` | Icon buttons shown at the right on hover. Up to 3. |
| `menu` | The right-click menu. Up to 30 items. |
| `open` | Opens on click: a file `{ path, line? }` or one of your tabs `{ view, key?, title?, params? }` |
| `command` | Runs on click: `{ command, args? }`. If there is `open`, only `open` is used. |
| `children` | Rows below this one that can be collapsed. |
| `collapsed` | If `true`, `children` are collapsed at first. |

```js
baton.views.provide("tree", () => ({
  body: {
    type: "list",
    rows: [
      {
        id: "src",
        icon: "folder",
        title: "src",
        children: [
          {
            id: "src/main.rs",
            file: "src/main.rs",
            title: "main.rs",
            detail: "12",
            open: { path: "src/main.rs", line: 12 },
            actions: [{ icon: "copy", label: "Show the name", command: "tell", args: { name: "main.rs" } }],
            menu: [{ label: "Hide", command: "hide", args: { name: "main.rs" }, danger: true }],
          },
        ],
      },
    ],
  },
}));
```

### Form: `type: "form"`

Shows input fields and buttons. A command gets the typed values in `values` of its **second argument**, named by each input's `id`.

```js
baton.views.provide("main", () => ({
  body: {
    type: "form",
    fields: [
      {
        type: "row",
        fields: [
          { type: "select", id: "method", value: "GET", small: true, options: [{ value: "GET" }, { value: "POST" }] },
          { type: "text", id: "url", label: "Address", placeholder: "https://" },
        ],
      },
      { type: "text", id: "memo", label: "Memo", multiline: true },
      { type: "check", id: "keep", label: "Keep a log", value: true },
      { type: "note", text: "Nothing is sent yet; it is only logged.", tone: "muted" },
    ],
    buttons: [{ label: "Send", command: "send", primary: true }],
    submit: { command: "send" },
  },
}));

baton.commands.on("send", async (args, { values }) => {
  if (!values.url) return baton.ui.toast("Enter an address.", { tone: "warn" });
  if (values.keep) console.log(values.method, values.url, values.memo);
});
```

Put inputs in `fields` and buttons in `buttons` (`primary` marks the main button). `submit` runs on Enter in a one-line input, and on `⌘/Ctrl+Enter`
anywhere.

| `type` | Fields | What comes in `values` |
| --- | --- | --- |
| `text` | `id`, `label?`, `value?`, `placeholder?`, `multiline?`, `password?`, `small?`, `disabled?` | A string |
| `select` | `id`, `options: [{ value, label? }]`, `label?`, `value?`, `change?`, `small?`, `disabled?` | The `value` of the chosen option (a string) |
| `check` | `id`, `label`, `value?`, `change?`, `disabled?` | `true` or `false` |
| `note` | `text`, `tone?` | Nothing (it is explanatory text) |
| `row` | `fields` (side by side; a `row` is not allowed inside) | A value for each input inside |

- `change` is a command `{ command, args? }` that runs when the user chooses another option or turns a checkbox on or off. Use it to change the view depending on the value.
- `small` takes, inside a `row`, only as much room as a short word needs.
- Each `id` must be unique across all the inputs and `code` parts of the view.

#### When typed values change

Your extension is not called for every letter typed. It gets the values in `values` when a command runs. Sending the view again (`refresh`) keeps what the user
typed. It changes only in these cases.

- If you send an input's `value` that is **different from the one you sent before**, only that input gets the new value. If you send the same `value` again, what was typed stays.
- If you change the view's `version` (any number or string), all inputs and `code` parts go back to the values you sent. Use this to empty a form after sending it.

```js
let sent = 0;
baton.views.provide("main", () => ({
  version: sent, // When this changes, the inputs are emptied.
  body: {
    type: "form",
    fields: [{ type: "text", id: "memo", label: "Memo" }],
    submit: { command: "add" },
  },
}));
baton.commands.on("add", async (args, { values }) => {
  if (!values.memo) return;
  console.log(values.memo);
  sent += 1;
  await baton.views.refresh("main");
});
```

- You may show `loading` instead of the form while sending. When you send the same inputs again, the typed values come back. While they are left out, they are not in `values`.
- Values are kept only in memory. Baton does not save or log them. They are gone when another folder is opened or Baton is closed.
- A `password` input is only shown as dots; your extension reads it as it is from `values`. Don't put it in [storage](#storing-values) or in the log.

### Table: `type: "table"`

Shows columns and rows. Baton does the sorting, the column resizing and the copying of cells and rows. Sorting only sorts **the rows you sent**.

```js
let shown = 50;
const numbers = Array.from({ length: 200 }, (_, i) => i + 1);

baton.views.provide("main", () => ({
  body: {
    type: "table",
    columns: [{ title: "Number", align: "right", width: 80 }, { title: "Square", align: "right" }, { title: "Even" }],
    rows: numbers.slice(0, shown).map((n) => ({ id: String(n), cells: [n, n * n, n % 2 === 0] })),
    more: shown < numbers.length ? { label: "Show more", command: "more" } : undefined,
    empty: "There are no numbers to show.",
  },
}));
baton.commands.on("more", async () => {
  shown += 50;
  await baton.views.refresh("main");
});
```

| Field | Meaning |
| --- | --- |
| `columns` | `{ title, width?, align?, editable?, nullable? }`. `width` is the width at first (in pixels), `align` is `left` (the default) or `right`, `editable` lets the user edit cells in that column, and `nullable` also lets them set a cell to `null`. |
| `rows` | `{ id?, cells, tone?, menu?, open?, command? }`. `open` and `command` work on double-click or Enter. |
| `cells` | Strings, numbers, `true`/`false` or `null`, in the order of the columns. Objects and arrays are shown as JSON text. |
| `id` | Keeps the selection when the view is sent again, and identifies rows when editing cells. |
| `more` | A button below the last row. Send many rows in parts, and send more of them when it is clicked. |
| `empty` | The text shown when there are no rows. |
| `edit` | `{ command, args? }`. Runs when the user changed a cell in an `editable` column. |

#### Editing cells

To let the user edit cells in place, set `editable: true` on those columns, give each editable row a unique `id`, and set `edit` on the table.
The user starts editing with a double-click, `F2`, `Enter` (when the row has no `open` or `command`), or the right-click menu. Columns with `nullable: true` also offer **Set to NULL**.

When the user saves a change, Baton runs the `edit` command with `edit: { row, column, value, old }` in its second argument. `value` is always the typed string or `null`, so validate and convert numbers or booleans in the command. If the command throws, Baton puts the old value back and shows the error. Cells with line breaks, objects/arrays, or text cut off at 1,000 characters aren't edited in place.

```js
const items = [
  { id: "1", name: "Apples", count: 3, note: null },
  { id: "2", name: "Pears", count: 5, note: "ripe" },
];

baton.views.provide("main", () => ({
  body: {
    type: "table",
    columns: [
      { title: "Name", editable: true },
      { title: "Count", align: "right", editable: true },
      { title: "Note", editable: true, nullable: true },
    ],
    rows: items.map((item) => ({
      id: item.id,
      cells: [item.name, item.count, item.note],
    })),
    edit: { command: "items.edit" },
  },
}));

baton.commands.on("items.edit", async (_args, { edit }) => {
  if (!edit) return;
  const item = items.find((one) => one.id === edit.row);
  if (!item) throw new Error("The row no longer exists.");
  if (edit.column === 0) {
    if (!edit.value || !edit.value.trim()) throw new Error("Name can't be empty.");
    item.name = edit.value;
  } else if (edit.column === 1) {
    const count = edit.value === null || edit.value.trim() === "" ? NaN : Number(edit.value);
    if (!Number.isInteger(count) || count < 0) throw new Error("Enter a whole number of 0 or more.");
    item.count = count;
  } else if (edit.column === 2) {
    item.note = edit.value;
  }
  await baton.views.refresh("main");
});
```

### Code: `type: "code"`

Shows text with syntax colors. Give `language` as a name (`rust`) or a file extension (`rs`). Use `wrap: true` to wrap long lines.

```js
baton.views.provide("main", () => ({
  body: { type: "code", language: "json", text: JSON.stringify({ name: "Baton" }, null, 2) },
}));
```

If you give it an `id`, the user can edit it, and commands get the text in `values[id]`. You can then also use `placeholder` and `submit` (`⌘/Ctrl+Enter`).
Edited text stays by the [same rules as inputs](#when-typed-values-change).

```js
baton.views.provide("main", () => ({
  body: { type: "code", id: "sql", language: "sql", text: "select 1;", submit: { command: "run" } },
}));
baton.commands.on("run", (args, { values }) => console.log(values.sql));
```

#### Completions while typing

A `code` with an `id` can offer what to type next. Give it `complete`, and register the function with the same `id` with `baton.views.complete`.
This needs Baton 0.3.7, so write `"baton": "0.3.7"` in [`extension.json`](#extensionjson).

```js
const tables = ["users", "orders"];
baton.views.provide("main", () => ({
  body: { type: "code", id: "sql", language: "sql", text: "select * from ", complete: { id: "names" } },
}));
baton.views.complete("names", () => tables.map((label) => ({ label, kind: "table" })));
```

- Baton asks when a word is started (not a number) and on `Ctrl+Space` (on macOS also `⌥Esc`). Characters in `triggers` ask too, such as `complete: { id: "names", triggers: ["."] }`.
- The function gets `{ view, key, params, id, text, offset }`: `text` is the whole text, and `text.slice(0, offset)` is what comes before the cursor. `key` is `""` in the sidebar.
- Return **everything that fits the place**, not only what starts with the typed word. Baton filters the list as the word goes on, without asking again.
- `null` or an empty list offers nothing. One answer can have up to 5,000.
- The list should show up quickly, so keep what takes long to get, such as the tables of a database, in memory instead of asking the server every time. An answer that comes after the cursor went elsewhere is not shown.

Each one is a string, or an object with these fields. A string is the same as an object with only a `label`.

| Field | Meaning |
| --- | --- |
| `label` | The name shown. What the user types is compared with it. |
| `kind` | What it is: `text` (the default), `keyword`, `function`, `variable`, `value`, `type`, `schema`, `table` or `column`. Shown beside the label if there is no `detail`. |
| `detail` | Shown faintly beside the label, such as the type of a column. |
| `info` | Markdown shown beside the list for the selected one. |
| `insert` | What is inserted. `label` if you leave it out. |
| `from` | Where the text to replace starts, as a position in `text`. It ends at the cursor. If you leave it out, it is the start of the word (letters, digits, `_` and `$`). |

#### The cursor and the selection

As its second argument, a command gets `selections` next to `values`: for each `code` with an `id` in that view, `{ start, end, cursor }`.
They are positions in a JavaScript string, so `values[id].slice(start, end)` is the selected text. `start` and `end` are the same when nothing is selected, and `cursor` is `start` or `end`.
This needs Baton 0.3.7.

```js
baton.commands.on("run", (args, { values, selections }) => {
  const text = String(values.sql ?? "");
  const at = selections.sql;
  console.log(at && at.start < at.end ? text.slice(at.start, at.end) : text);
});
```

A `code` that was never shown isn't there. `selections` is `{}` when the command runs from the command palette or with `baton.commands.run`.

### Markdown: `type: "markdown"`

Good for formatted text, such as explanations and help. Links open in the system browser, and **images are not shown.**

```js
baton.views.provide("main", () => ({
  body: {
    type: "markdown",
    text: "# Help\n\n- Click **Refresh** to read again.\n- [Baton repository](https://github.com/Baton-IDE/Baton)",
  },
}));
```

### Split views: `type: "split"`

Splits the view in two. `first` and `second` take exactly what `body` takes, and you can put another `split` inside, up to three levels deep.

```js
baton.views.provide("main", () => ({
  body: {
    type: "split",
    direction: "right",
    size: 0.3,
    first: { type: "list", rows: [{ id: "a", title: "First post" }] },
    second: { type: "markdown", text: "# First post" },
  },
}));
```

| Field | Meaning |
| --- | --- |
| `direction` | `down` (the default) is top and bottom, `right` is left and right. |
| `size` | The share that `first` takes at first. 0.1 to 0.9, and 0.5 by default. The user can move the dividing line. |

`values` holds the values of all the parts together.

### Waiting: `type: "loading"`

Show this while you do something that takes long. `text` is optional. When the work is done, call `refresh` and send the result.

```js
let loading = false;
let result = "Not read yet.";

baton.views.provide("main", () => ({
  toolbar: [{ icon: "refresh-cw", label: "Read", command: "load" }],
  body: loading ? { type: "loading", text: "Reading…" } : { type: "message", text: result },
}));
baton.commands.on("load", async () => {
  loading = true;
  await baton.views.refresh("main");
  await new Promise((resolve) => setTimeout(() => resolve(null), 1000)); // Stands for work that takes long.
  result = "Done reading.";
  loading = false;
  await baton.views.refresh("main");
});
```

### Notice at the top: `banner`

Shows a notice above the view and keeps `body` as it is. It is good for saying why something failed. It is `{ text, tone?, button? }`.

```js
let failed = true;
baton.views.provide("main", () => ({
  banner: failed ? { text: "Couldn't read.", tone: "danger", button: { label: "Try again", command: "retry" } } : undefined,
  body: { type: "list", rows: [{ id: "old", title: "An item read earlier" }] },
}));
baton.commands.on("retry", async () => {
  failed = false;
  await baton.views.refresh("main");
});
```

### Buttons

The toolbar, `actions`, `menu`, the `button` of a message and of a `banner`, the `buttons` of a form and the `more` of a table all take
`{ label, command, args?, icon?, danger?, disabled?, primary? }`.
The toolbar and `actions` only show the icon, so always set `icon`. `danger` does not apply there. `primary` marks the main button of a form.
The same button can't be clicked again until its command is done.

### Tab views

A view with `place: "tab"` is opened with the `open` of a row or with `baton.views.open`. With the same `key`, Baton goes to the tab that is already open; with another one, you get a new tab.
The view function gets `params` as they are.

```js
baton.commands.on("show", ({ id }) =>
  baton.views.open({ view: "detail", key: id, title: "Note", params: { id } }),
);
baton.views.provide("detail", ({ key, params }) => ({
  title: `Note ${params.id}`,
  body: { type: "list", rows: [{ id: "key", title: "key", subtitle: key }] },
}));
```

Open tabs come back with their `params` when you start Baton again. A tab whose `params` are over 64 KB does not come back, so keep the content in storage and pass only the `id`.
`baton.views.refresh("detail")` draws all the tabs of that view again, and `refresh("detail", key)` only one tab.

#### When a tab is closed

`baton.views.onClose` calls your function after the user closed a tab view, for example to close a connection you opened for that tab. It needs Baton 0.3.7.

```js
baton.views.onClose(({ view, key }, { values }) => console.log("closed", view, key, values));
```

- The first argument is the tab's `{ view, key, params }`. The second has `values`, what was typed into it.
- It can't keep the tab open.
- It is **not called** when Baton quits, when another folder is opened or when the extension isn't running. So don't count on it to save something. Sockets are closed anyway when the extension stops.
- Call the function that `onClose` returns to stop being told.

### Example: a search tab

This example puts the above together: a tab with a `code` part at the top for the words to search, and a `table` of results below. It does not use the network; it searches a list
written in the code. `extension.json`:

```json
{
  "id": "fruit-search",
  "name": "Fruit search",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "search", "title": "Fruit search", "place": "tab" }],
    "commands": [{ "id": "open", "title": "Open fruit search" }]
  }
}
```

`main.js`:

```js
const fruits = [
  { name: "apple", color: "red", price: 1200 },
  { name: "banana", color: "yellow", price: 800 },
  { name: "strawberry", color: "red", price: 3000 },
];
let query = "red";

/** The fruits with `word` in their name or color. All of them if it is empty. @param {string} word */
const find = (word) => fruits.filter((fruit) => `${fruit.name} ${fruit.color}`.includes(word.trim()));

baton.commands.on("open", () => baton.views.open({ view: "search", title: "Fruit search" }));

baton.views.provide("search", () => ({
  toolbar: [{ icon: "play", label: "Search", command: "run" }],
  body: {
    type: "split",
    size: 0.3,
    first: { type: "code", id: "query", text: query, placeholder: "Name or color", submit: { command: "run" } },
    second: {
      type: "table",
      columns: [{ title: "Name" }, { title: "Color" }, { title: "Price", align: "right" }],
      rows: find(query).map((fruit) => ({ id: fruit.name, cells: [fruit.name, fruit.color, fruit.price] })),
      empty: "No fruit found.",
    },
  },
}));

baton.commands.on("run", async (args, { values }) => {
  query = values.query ?? query; // The last search is still shown after you close the tab and open it again.
  await baton.views.refresh("search");
});
```

Run **Open fruit search** from the command palette, type `yellow` at the top and press `⌘/Ctrl+Enter`.

### Example: a SQL tab

A tab with a query on top and the result below. **Run** (or `⌘/Ctrl+Enter`) runs the selected text, or everything if nothing is selected. Typing offers keywords and tables,
and after `users.` the columns of `users`. Each tab has its own connection, which is closed with the tab. `extension.json`:

```json
{
  "id": "sql-tab",
  "name": "SQL tab",
  "version": "0.1.0",
  "baton": "0.3.7",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "views": [{ "id": "query", "title": "SQL", "place": "tab" }],
    "commands": [{ "id": "open", "title": "New SQL tab" }]
  }
}
```

`main.js`:

```js
/** @typedef {{ columns: string[], rows: string[][] }} Result */
/** @typedef {{ run: (sql: string) => Promise<Result>, close: () => void }} Connection */

// With a real database, read the tables and columns once after connecting and keep them here.
/** @type {Record<string, Record<string, string>>} */
const schema = {
  users: { id: "integer", name: "text", email: "text" },
  orders: { id: "integer", user_id: "integer", total: "numeric" },
};
const keywords = ["select", "from", "where", "join", "on", "group by", "order by", "limit"];

/**
 * A STAND-IN. Put your database's protocol here, over `baton.socket` (and request the `socket` permission).
 * It only gives back the query it got, so you can see what would be sent.
 * @returns {Promise<Connection>}
 */
async function connect() {
  return {
    run: async (sql) => ({ columns: ["Query received"], rows: [[sql]] }),
    close: () => {}, // socket.close()
  };
}

/** By the key of the tab. @type {Map<string, Promise<Connection>>} */
const connections = new Map();
/** @type {Map<string, Result>} */
const results = new Map();

/** @param {string} key */
function connectionFor(key) {
  let connection = connections.get(key);
  if (!connection) {
    connection = connect();
    connections.set(key, connection);
    connection.catch(() => connections.delete(key)); // Try again next time.
  }
  return connection;
}

baton.commands.on("open", () => baton.views.open({ view: "query", key: String(Date.now()), title: "SQL" }));

baton.views.provide("query", ({ key }) => {
  const result = results.get(key);
  const run = { command: "run", args: { key } };
  return {
    toolbar: [{ icon: "play", label: "Run", ...run }],
    body: {
      type: "split",
      size: 0.4,
      first: {
        type: "code",
        id: "sql",
        language: "sql",
        text: "select * from users;",
        submit: run,
        complete: { id: "sql", triggers: ["."] },
      },
      second: result
        ? { type: "table", columns: result.columns.map((title) => ({ title })), rows: result.rows.map((cells) => ({ cells })) }
        : { type: "message", text: "Press ⌘/Ctrl+Enter to run the query." },
    },
  };
});

baton.views.complete("sql", ({ text, offset }) => {
  // After `users.` or `users.na`, only the columns of that table.
  const table = /(\w+)\.\w*$/.exec(text.slice(0, offset))?.[1];
  if (table) {
    return Object.entries(schema[table] ?? {}).map(([label, detail]) => ({ label, detail, kind: "column" }));
  }
  /** @type {Completion[]} */
  const tables = Object.keys(schema).map((label) => ({ label, kind: "table" }));
  /** @type {Completion[]} */
  const words = keywords.map((label) => ({ label, kind: "keyword" }));
  return [...tables, ...words];
});

baton.commands.on("run", async ({ key }, { values, selections }) => {
  const text = String(values.sql ?? "");
  const at = selections.sql;
  const sql = at && at.start < at.end ? text.slice(at.start, at.end) : text;
  if (!sql.trim()) return;
  const connection = await connectionFor(key);
  results.set(key, await connection.run(sql));
  await baton.views.refresh("query", key);
});

baton.views.onClose(({ view, key }) => {
  if (view !== "query") return;
  connections.get(key)?.then((connection) => connection.close()).catch(() => {});
  connections.delete(key);
  results.delete(key);
});
```

Run **New SQL tab** from the command palette, select part of the query and press `⌘/Ctrl+Enter`.

## Commands

```js
baton.commands.on("greet", (args) => baton.ui.toast(`Hello, ${args?.name ?? "everyone"}!`));
```

The function gets the `args` written on the button or row. It gets `null` if there are no `args`, or when the command runs from the command palette.

`values` of the second argument holds **the current values** of the [inputs](#form-type-form) and of the [`code`](#code-type-code) parts with an `id`, in the view that ran the command,
named by `id`. It is `{}` when the command runs from the command palette or with `baton.commands.run`. So also think about the case where a value is missing.
The second argument also has [`selections`](#the-cursor-and-the-selection), the selected text of the `code` parts.

```js
baton.commands.on("save", (args, { values }) => console.log(args, values.name ?? "(run without a view)"));
```

If a command ends with an error, Baton shows it as a notice. It has to end within 10 minutes, including the time spent waiting for dialogs.
To call another command from your code, use `await baton.commands.run("greet", { name: "Baton" })`. You can only call commands of this extension.

## Permissions

You can always use your own views, commands, notices and storage. To see what belongs to the user, such as the folder's files or the Git log, list it in
`contributes.code.permissions` of `extension.json`, and the user has to allow it.

```json
{
  "id": "todo-list",
  "name": "All TODOs",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": {
        "files.read": ["**/*.rs", "docs/**"],
        "files.write": ["TODO.md"],
        "git.read": true,
        "history.read": true,
        "editor.active": true
      }
    },
    "views": [{ "id": "todos", "title": "TODO", "icon": "list-checks" }]
  }
}
```

| Permission | Value | What you can do |
| --- | --- | --- |
| `files.read` | A list of path patterns | Read those files, search them and know when they change |
| `files.write` | A list of path patterns | Create, change, rename those files and move them to the trash |
| `git.read` | `true` | See the Git status, the list of commits and the changes |
| `history.read` | `true` | See the edit history of the History tab |
| `editor.active` | `true` | Know the path and language of the file in front (not its content) |
| `http` | A list of addresses | Send web requests to those addresses ([how to write them](#web-requests-and-passwords)) |
| `secrets` | `true` | Keep passwords and tokens, and put them into requests without seeing their values |
| `secrets.read` | `true` | Read the values of the kept passwords |
| `socket` | A list of addresses | Connect to those servers directly over TCP/TLS ([how to write them](#connecting-to-a-server-directly-sockets)) |
| `server` | `true` | Open a [web server](#local-web-server) that only this computer can reach |
| `ipc` | A list of app names (only `"discord"` for now) | [Connect to that app](#connecting-to-apps-on-this-computer) running on this computer |
| `background` | `true` | [Start by itself and keep working](#working-while-its-views-are-closed) without a view being opened |

- Write path patterns from the open folder, with `/` between the parts. `**` means all files. Up to 50 in one list, each up to 200 characters.
- Don't request everything, as in `"files.read": ["**"]`; list **only the files you need**. The user sees exactly what you wrote and decides whether to allow it.
- The user sees what the extension requested and allows it. They can turn it off on the extension's page at any time, and when what is allowed changes, a running extension restarts.
- Permissions **added** by an update stay off until they are allowed. What was allowed before keeps working.
- The same goes for an extension you are making. If you add a permission to `extension.json`, you have to allow it on the extension's page before you can use it.

A request that is not allowed throws an `Error` that says why. So that your view does not break without a permission, catch it with `try`/`catch` and tell the user.
`onChange` is simply not called without the permission, with no error.

```js
baton.views.provide("todos", async () => {
  try {
    const hits = await baton.files.search({ query: "TODO", glob: "**/*.rs" });
    return {
      body: {
        type: "list",
        rows: hits.map((hit) => ({
          id: `${hit.path}:${hit.line}`,
          file: hit.path,
          title: hit.text.trim(),
          detail: String(hit.line),
          open: { path: hit.path, line: hit.line },
        })),
      },
    };
  } catch (error) {
    console.warn(error);
    return { body: { type: "message", text: "Allow reading files on the extension's page.", tone: "warn" } };
  }
});
```

### Rules that always apply

Even with a permission, the following is not possible.

- You can't see or change files outside the open folder. `..` and links that lead out of the folder are refused too.
- `.git/`, `.baton/`, `.env`, `.env.*`, `.envrc`, `.npmrc`, `.netrc`, `.pypirc`, `.ssh/`, `.aws/`, `.gnupg/` and private keys (`id_rsa`, `*.pem`,
  `*.key` and so on) can't be read or changed. They are also left out of lists, searches and Git results.
- Tool settings that could make a program run when saved (`.claude/`, `.codex/`, `.gemini/`, `.cursor/`, `.vscode/`, `.idea/`, `.zed/`, `.husky/`,
  `.githooks/`, `.mcp.json`) and instructions for agents (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`) can only be read.
- Secret files with other names (for example `credentials.json`) are not protected. Request only the paths you really need.

## Reading and writing files

With the `files.read` permission you use `read`, `list`, `search` and `stat`; with `files.write` you use `write`, `rename` and `trash`.
`write` also creates missing folders, and `rename` does not overwrite a file that exists. `rename` and `trash` work on one file at a time.

```js
baton.commands.on("collect", async () => {
  const paths = await baton.files.list({ glob: "docs/**", limit: 100 });
  let index = "# List of documents\n\n";
  for (const path of paths) {
    const file = await baton.files.stat(path); // null if it does not exist.
    if (file) index += `- ${path} (${file.size} bytes)\n`;
  }
  await baton.files.write("TODO.md", index);
});

// Draws the view again when a file of the folder changes. You are not told what changed.
baton.files.onChange(() => baton.views.refresh("todos"));
```

- `read` only reads UTF-8 text of up to 1 MB.
- `list` and `search` follow `.gitignore`, and leave out names that start with `.` and folders such as `node_modules` and `target`. They stop at `limit`.
- `search` gives a list of `{ path, line, text }`, and you can set `regex`, `matchCase`, `wholeWord`, `glob` and `limit`.
- In a large folder, you get an error if it does not finish within 20 seconds. The whole folder is walked even with a `glob`, so if your view is slow, keep the result in a variable and use that.
- You can make many calls with `Promise.all`. File, Git and history requests start in order, 8 at a time.
- If another folder is opened while you wait, the request ends with an error.

### Saving where the user wants

With `baton.files.saveAs({ name })`, the user chooses where to save a file in the system save dialog, and you write it in pieces of any size (text or binary). It needs no permission because the user picks the place each time, and it returns `null` if they cancel.

```js
baton.commands.on("exportCsv", async () => {
  const file = await baton.files.saveAs({ name: "export.csv" });
  if (!file) return;
  try {
    await file.write("id,name\n");
    for (let i = 1; i <= 100; i++) {
      await file.write(`${i},Item ${i}\n`);
    }
    await file.close();
    await baton.ui.toast(`Saved ${file.name}.`, { tone: "ok" });
  } catch (err) {
    await file.abort();
    throw err;
  }
});
```

- `file.name` is only the file name the user chose, without the folder path.
- `write` accepts a string (UTF-8) or binary data (`Uint8Array`, `ArrayBuffer`, `DataView`) and adds pieces in the order you call it.
- Nothing is placed at the destination until `close()` finishes (an existing file stays unchanged). Call `abort()` to discard what was written; it may be called several times.
- Up to 4 files can be saved at once, up to 4 GB each.

## SQLite databases

With the `files.read` permission you can open SQLite database files in the open folder through `baton.sqlite.open`. To write (`write: true`), you need both `files.read` and `files.write` for that path. Protected files such as `.git/`, `.baton/` and `.env*`, paths outside the folder and links leading out are refused.

```js
/** @type {string[]} */
let tables = [];
/** @type {SqliteResult | null} */
let result = null;
let selected = "";

/** @param {SqliteValue} value @returns {Cell} */
function formatCell(value) {
  if (typeof value === "bigint") return value.toString();
  if (value instanceof Uint8Array) return `<${value.byteLength} bytes>`;
  return value;
}

baton.commands.on("inspect", async () => {
  const db = await baton.sqlite.open({ path: "data/app.db" });
  try {
    const list = await db.query(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    );
    tables = list.rows.map((row) => String(row[0]));
    selected = tables[0] ?? "";
    if (selected) {
      const escaped = selected.replace(/"/g, '""');
      result = await db.query(`SELECT * FROM "${escaped}"`, null, { limit: 200 });
    } else {
      result = null;
    }
  } finally {
    await db.close();
  }
  await baton.views.refresh("db");
});

baton.views.provide("db", () => ({
  toolbar: [{ icon: "refresh-cw", label: "Load", command: "inspect" }],
  body: {
    type: "split",
    direction: "right",
    size: 0.3,
    first: {
      type: "list",
      rows: tables.map((name) => ({ id: name, title: name })),
    },
    second: result
      ? {
          type: "table",
          columns: result.columns.map((col) => ({ title: col.type ? `${col.name} (${col.type})` : col.name })),
          rows: result.rows.map((row) => ({ cells: row.map(formatCell) })),
          empty: selected ? `No rows in ${selected}.` : "No rows.",
        }
      : { type: "message", text: "Click Load to inspect data/app.db." },
  },
}));
```

- Pass `{ path, write: true, create: true }` to create a missing database file; `create` only works with `write: true`, and the parent folder must already exist.
- `query(sql, params?, options?)` runs **exactly one** SQL statement (trailing comments, whitespace and `;` are fine). Bind positional parameters (`?`, `?1`) with an array, or named parameters (`:a`, `@a`, `$a`, with or without the leading symbol) with an object.
- `exec(sql, options?)` runs a script with one or more statements and returns no rows. Transactions (`BEGIN` / `COMMIT` / `ROLLBACK`) stay open across calls on the same database handle.
- Integers outside `±(2^53 - 1)` come back as `bigint`; smaller integers and floats come back as `number` (including `Infinity` and `-Infinity`); `BLOB` values come back as `Uint8Array`. For parameters, `true`/`false` become `1`/`0`, safe integers bind as `INTEGER`, other numbers as `REAL`, and `bigint` values must fit in 64 bits.
- Each open database runs on its own thread. Up to 8 databases can be open at once, with up to 16 waiting requests per database. Always `close()` a database when you are done; Baton also closes all open databases when the extension stops.
- `query` returns up to `limit` rows (1,000 by default, 20,000 at most) and stops around 4 MB of reply data, setting `more: true` when more rows remain (if the first row alone is too large, use `substr()`). Non-readonly statements with `RETURNING` still run to completion.
- `timeout` defaults to 30 seconds (up to 10 minutes), and `signal` (`AbortSignal`) cancels a running statement at once. After a timeout or cancel, the connection stays usable.
- For safety, `ATTACH`, `DETACH`, `VACUUM INTO`, `load_extension`, `fts3_tokenizer` and unsafe `PRAGMA`s (including `database_list` and `pragma_database_list`) are refused. Plain `VACUUM` and harmless metadata/session `PRAGMA`s (such as `table_info`, `table_list`, `index_list`, `foreign_keys`, `journal_mode`, `integrity_check` and `user_version`) work.

### A database outside the folder

`baton.sqlite.pick()` lets the user choose a database file anywhere on the computer. It needs no permission, because the user picks the file. You get an `id` and the file name, never the path. The `id` also works after Baton is restarted, so keep it to open the same file again.

```js
baton.commands.on("connect", async () => {
  const file = await baton.sqlite.pick({ write: true });
  if (!file) return;
  await baton.storage.set("last", file.id);
  const db = await baton.sqlite.open({ file: file.id, write: true });
  try {
    const { rows } = await db.query("SELECT count(*) FROM sqlite_master");
    await baton.ui.toast(`${file.name}: ${rows[0]?.[0]} objects`);
  } finally {
    await db.close();
  }
});
```

- A file picked without `write: true` can only be read. To write to it, call `pick` again with `write: true`.
- With `{ write: true, create: true }`, the user can also name a new file.
- `open` fails if the file is gone, or if it isn't among the last 100 files the user picked for your extension. Let the user choose it again.

## Git and edit history

The `git.read` permission lets you read Git, and `history.read` the records of the History tab. Both are read-only.

```js
baton.commands.on("summary", async () => {
  const status = await baton.git.status(); // null if this is not a Git repository.
  if (!status) return;
  const [last] = await baton.git.log({ limit: 1 });
  if (!last) return;
  const changed = await baton.git.commitFiles(last.hash);
  console.log(status.branch, status.files.length, last.subject, changed.length);
  if (changed.length > 0) {
    const { before, after } = await baton.git.diff(changed[0].path, { commit: last.hash });
    console.log(before?.length, after?.length); // null if the file does not exist on that side.
  }
  for (const entry of await baton.history.list({ limit: 5 })) {
    console.log(new Date(entry.time).toISOString(), entry.kind, entry.path);
  }
});
```

- Both `time` values are in milliseconds, so use them as `new Date(time)`.
- `git.diff(path)` is the change that is not staged yet, `{ staged: true }` the staged change, and `{ commit }` the change of that commit.
- `git.diff` does not show files left out by `.gitignore`, or files over 1 MB.
- A file that you changed again after staging it appears twice in `status().files` (with `staged` `true` and `false`). The `status` of a file with a conflict is `U`.
- `git.log` gives the commits of the whole repository, not only of the open folder.
- The edit history holds the latest 200 entries at most, and does not say who made the change.

## The open file

With the `editor.active` permission you can get the `{ path, language }` of the file in front. It is `null` if no file is in front.

```js
baton.editor.onChange(() => baton.views.refresh("main"));
baton.views.provide("main", async () => {
  const file = await baton.editor.active();
  const text = file ? `${file.path} (${file.language ?? "plain text"})` : "No file is open.";
  return { body: { type: "message", text } };
});
```

## Painting the editor

With `baton.editor.decorate(id, fn)`, you paint behind the text of the files shown in the editor. Use it when something should stand out, such as indentation, color codes or TODOs.

List `decorations` in `extension.json` and request the permissions. You need `editor.active` because you have to know the open file, and `files.read` because you get its content.

```json
{
  "id": "todo-marks",
  "name": "TODO marks",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": { "editor.active": true, "files.read": ["**"] }
    },
    "decorations": [{ "id": "todo", "title": "TODO marks" }]
  }
}
```

```js
baton.editor.decorate("todo", (file) => {
  /** @type {Decoration[]} */
  const found = [];
  file.text.split("\n").forEach((line, i) => {
    const start = line.indexOf("TODO");
    if (start >= 0) {
      found.push({ line: i + 1, start, end: start + 4, color: { light: "#ffb30055", dark: "#ffd54f33" } });
    }
  });
  return found;
});
```

- The extension starts when a file it can paint is first shown in the editor. It does not need views or commands.
- The function is called when a file is shown, and each time you pause while editing, so make it finish quickly. The list you return replaces everything painted before.
- Lines count from 1 and positions from 0. For several lines, write one entry per line.
- Colors are `#rrggbb` or `#rrggbbaa`. Keep them transparent so that the text and the selection stay visible.
- When a setting changes, paint again with `baton.editor.refreshDecorations("todo")`.
- Up to 20,000 marks per `id` are painted in one file, and the rest are left out. The function is not called for files over 1 MB, for diff views, or for [protected files](#reading-and-writing-files) such as `.env`.

There is also the [`indent-rainbow`](examples/indent-rainbow) example, which paints each level of indentation in a different color.

## Settings

List what users can change under `settings` in `extension.json`. Baton shows them on the extension's page and keeps the values. You don't need a permission.

```json
{
  "id": "todo-marks",
  "name": "TODO marks",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js" },
    "settings": [
      { "id": "color", "title": "Color", "type": "color", "default": "#ffb300" },
      { "id": "words", "title": "Words to find", "description": "Separate them with commas.", "type": "string", "default": "TODO, FIXME" },
      { "id": "limit", "title": "Most results", "type": "number", "default": 100, "min": 1, "max": 1000 }
    ]
  }
}
```

```js
const words = baton.settings.get("words").split(",").map((/** @type {string} */ word) => word.trim());
baton.settings.onChange(() => console.log("Now the color is", baton.settings.get("color")));
```

| `type` | What the user sees | Value |
| --- | --- | --- |
| `boolean` | A switch | `true` or `false` |
| `number` | A number field, with `min` and `max` if you set them | A number |
| `string` | A text field, with a `placeholder` if you set one | Text of up to 10,000 characters |
| `select` | A menu with the `options` (`[{ "value": "a", "label": "A" }]`) | The `value` of an option |
| `color` | A color picker | `"#rrggbb"`, or `"#rrggbbaa"` if the default has eight digits |

- Every setting needs an `id`, a `title`, a `type` and a `default` (only `string` can do without one). `description` is optional. You can have up to 50.
- After a change, Baton asks for the visible [views](#views) and [decorations](#painting-the-editor) again by itself. Read the values inside those functions, not once at the start.
- `baton.settings.set("color", "#00aaff")` changes a setting from your code, for example in a command. `null` goes back to the default.
- If an update changes a setting so that the saved value no longer fits, the default is used.
- The values are the same in every folder. For passwords, use [`baton.secrets`](#web-requests-and-passwords) instead.

## Storing values

Stores values that can be turned into JSON, by name. Reading a name that does not exist gives `null`.

```js
baton.commands.on("count", async () => {
  // Stored for each open folder. Fails when no folder is open.
  const count = ((await baton.storage.workspace.get("count")) ?? 0) + 1;
  await baton.storage.workspace.set("count", count);
  // Shared by all folders.
  await baton.storage.set("lastFolder", baton.workspace.name);
  console.log(await baton.storage.keys());
});
```

- There are `get`, `set`, `delete` and `keys`. One store (the shared one, or the one of a folder) holds up to 5 MB in total.
- Values are kept in Baton's data folder, not in the project folder. The values of a folder are found by the folder's path, so if you move the folder, you start over.
- Stored values stay even after the extension is removed.
- They are not encrypted. Keep passwords and tokens in [`baton.secrets`](#keeping-passwords), not here.
- Don't wait long between reading a value, changing it and writing it back. Get the answer of a dialog first, and then read. Otherwise you overwrite a value that changed in the meantime.

## Web requests and passwords

List the addresses you send requests to in the `http` permission, and you can use the same `fetch` as in a browser. Leave passwords and tokens with Baton through the `secrets` permission.

```json
{
  "id": "my-issues",
  "name": "My issues",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": {
        "http": ["https://api.github.com"],
        "secrets": true
      }
    },
    "views": [{ "id": "issues", "title": "Issues", "icon": "list-checks" }],
    "commands": [{ "id": "login", "title": "Enter GitHub token" }]
  }
}
```

- Write an address like `https://api.github.com`, without a path and without a `/` at the end. `https://*.example.com` is every name below it (not `example.com` itself),
  and `http://localhost:*` is every port.
- If your extension lets the user type an address, add `"ask"`. Each time you first send to an address that is not in the list, Baton asks the user.
  If you only send to fixed addresses, list just those, without `"ask"`.
- A name allowed as an internet address is refused if it points to this computer or a local network. You can't connect to Baton's own port either.

### Sending requests

```js
baton.commands.on("find", async () => {
  try {
    const url = new URL("https://api.github.com/search/repositories");
    url.searchParams.set("q", "language:rust");
    const response = await fetch(url, { headers: { Accept: "application/json" } });
    if (!response.ok) throw new Error(`The server answered ${response.status}.`);
    const found = await response.json();
    await baton.ui.toast(`Found ${found.total_count} repositories.`);
  } catch (error) {
    console.warn(error);
    await baton.ui.toast("Couldn't search. The reason is in the log.", { tone: "danger" });
  }
});
```

- An answer like 404 or 500 is not an error. Check `response.ok` or `response.status`. If the request is not allowed or the connection fails, a `TypeError` that says why is thrown.
- Send a body as a string, `URLSearchParams`, or bytes such as an `ArrayBuffer` or a `Uint8Array`. Turn JSON into text with `JSON.stringify` and set `Content-Type` yourself.
- Answers that send you to another address (redirects) are followed. The new address must be allowed too. With `redirect: "manual"` you get that answer as it is, and with `"error"` you get an error.
- Up to 6 requests are sent at a time, and the rest wait in order. Call as many as you like; you don't need to queue them yourself.

### Canceling and time limits

If you cancel with an `AbortController`, `fetch` throws an `AbortError` right away. It is useful to cancel the previous request when you start a new search.

```js
let last = new AbortController();
baton.commands.on("search", async (text) => {
  last.abort();
  const { signal } = (last = new AbortController());
  try {
    const url = `https://api.github.com/search/issues?${new URLSearchParams({ q: String(text) })}`;
    const response = await fetch(url, { signal, timeout: 10_000 });
    return await response.json();
  } catch (error) {
    if (!signal.aborted) throw error; // If we canceled it ourselves, end quietly.
  }
});
```

- `timeout` is not part of the standard; Baton added it. It is in milliseconds, 30 seconds by default and 120 seconds at most. It counts from when the request is sent.
- You can also use `signal: AbortSignal.timeout(10_000)`. This also counts the time spent waiting in line, and throws a `TimeoutError`.

### Keeping passwords

To get a token from the user, don't use `baton.ui.input` or a form; use `baton.secrets.ask`. The user types it into a window of Baton, and **the value does not come to your extension**.
Write `{{secret:name}}` in a request header, and Baton replaces it with the value when it sends the request.

```js
const origin = "https://api.github.com";

baton.commands.on("login", async () => {
  const saved = await baton.secrets.ask({ name: "token", title: "GitHub token", origin });
  if (saved) await baton.views.refresh("issues");
});

baton.views.provide("issues", async () => {
  if (!(await baton.secrets.has("token"))) {
    return { body: { type: "message", text: "A GitHub token is needed.", button: { label: "Enter token", command: "login" } } };
  }
  const response = await fetch(`${origin}/issues`, { headers: { Authorization: "Bearer {{secret:token}}" } });
  if (!response.ok) return { body: { type: "message", text: `GitHub answered ${response.status}.`, tone: "warn" } };
  /** @type {{ id: number, title: string }[]} */
  const issues = await response.json();
  return { body: { type: "list", rows: issues.map((issue) => ({ id: String(issue.id), title: issue.title })) } };
});
```

- `origin` is the only address the password can be sent to. A password saved without it can't be used with `{{secret:name}}`, and a request that tries to send it to another address fails.
- `{{secret:name}}` is only replaced in request headers. It is not replaced in the address or the body.
- `ask` returns `true` when the password was saved and `false` when it was canceled. There are also `has(name)`, `delete(name)` and `keys()`.
- Keep a value that your extension already knows, such as a token you got by logging in, with `baton.secrets.set(name, value, { origin })`.
- `baton.secrets.get(name)`, which reads the value, needs the separate `secrets.read` permission. Request it **only when you really need it**, such as to compute a signature with the value or to log in over a [socket](#connecting-to-a-server-directly-sockets). Most of the time, `{{secret:name}}` is enough.
- Passwords are stored encrypted, and the key is kept in the operating system's key store. If the key store can't be used, saving fails.
- Don't log passwords with `console.log` or save them in `baton.storage`.

### What is there and what is not

- There is: `fetch`, `Headers`, `Request`, `Response`, `AbortController`, `AbortSignal`, `URL`, `URLSearchParams`, `TextEncoder`, `TextDecoder` (UTF-8 only), `atob`, `btoa`.
- There is no streaming. An answer arrives after all of it was received, and `response.body` is always `null`. Read it with `text()`, `json()`, `bytes()` or `arrayBuffer()`.
- If you need a TCP connection, use [sockets](#connecting-to-a-server-directly-sockets).
- There is no `FormData`, `Blob`, `WebSocket` or `XMLHttpRequest`. Cookies are not kept either; if you need them, read them yourself with `response.headers.getSetCookie()`.
- There are no Node modules such as `http` and `https`. Instead of an npm package that uses them, choose one that uses `fetch`.

## Connecting to a server directly (sockets)

For a server that speaks something other than HTTP, such as a database, you open a TCP connection with `baton.socket`. Your extension implements the protocol itself.
In the `socket` permission, list the servers to connect to as **`name:port`**.

| Value | Meaning |
| --- | --- |
| `db.example.com:5432` | That port of that server |
| `*.example.com:5432` | Every name below it (not `example.com` itself) |
| `localhost:*` | Every port of this computer |
| `"ask"` | For when the user types the address. Baton asks each time you first connect to an address that is not in the list |

You can't open a socket to an address that is allowed for `http`, and the other way around. As with [web requests](#web-requests-and-passwords), a name allowed as an internet address is refused if it points to this computer or
a local network, and you can't connect to Baton's own port. You can't accept connections with a socket.
A web server that only this computer can reach is opened with the [local web server](#local-web-server).

### Send one line and get the answer

`extension.json`:

```json
{
  "id": "send-line",
  "name": "Send a line",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js", "permissions": { "socket": ["localhost:7000"] } },
    "views": [{ "id": "main", "title": "Send a line", "icon": "plug" }]
  }
}
```

`main.js`:

```js
let answer = "Nothing sent yet.";

/** Sends one line and gets the first line the server answers. @param {string} line */
async function ask(line) {
  const socket = await baton.socket.connect({ host: "localhost", port: 7000, timeout: 5000 });
  // Close if there is no answer. The waiting read ends with an error.
  const timer = setTimeout(() => socket.close(), 20_000);
  try {
    await socket.write(`${line}\n`);
    const decoder = new TextDecoder();
    let received = "";
    for await (const chunk of socket) {
      // One line may arrive in several parts. stream: true joins a character that was cut to the next part.
      received += decoder.decode(chunk, { stream: true });
      const end = received.indexOf("\n");
      if (end >= 0) return received.slice(0, end);
    }
    throw new Error("The server closed the connection before the whole answer arrived.");
  } finally {
    clearTimeout(timer);
    socket.close();
  }
}

baton.views.provide("main", () => ({
  body: {
    type: "split",
    first: {
      type: "form",
      fields: [{ type: "text", id: "line", label: "Text to send" }],
      buttons: [{ label: "Send", command: "send", primary: true }],
      submit: { command: "send" },
    },
    second: { type: "message", text: answer },
  },
}));

baton.commands.on("send", async (args, { values }) => {
  answer = await ask(String(values.line ?? ""));
  await baton.views.refresh("main");
});
```

Run `nc -l 7000` (macOS) in a terminal, click **Send**, and then type one line of answer in that terminal.

### Sending and receiving

| What you call | What it does |
| --- | --- |
| `await socket.write(data)` | Sends a string (as UTF-8), an `ArrayBuffer`, a `Uint8Array` and so on. Data is sent in the order of the calls, and copied when you call, so you may change it right away. |
| `await socket.read()` | Gets what has arrived, as a `Uint8Array`. It is `null` if the other side has finished sending. You can only call it once at a time. |
| `for await (const chunk of socket)` | Reads until the end. If you leave early with `break`, `return` or an error, the socket is closed. |
| `await socket.end()` | Says that you will send no more. You can still receive. |
| `socket.close()` | Closes. A waiting `read` or `write` ends with the error `The socket is closed.` You may call it several times. |
| `socket.closed` | `true` if `close` was called. |

- Data is only received when you call `read`. Even if your extension is slow, data does not pile up in it.
- Once a `write` fails, every `write` after it fails too. This is to stop you from sending on with a part missing in the middle, so connect again.
- To cancel a connection attempt, pass the signal of an `AbortController` to `connect({ host, port, signal })`. `signal` only works while connecting.
  To stop after you are connected, call `close`.

### Reading an exact number of bytes

`read` gives you **as much as has arrived so far**. What was sent at once may arrive in pieces, and what was sent in several parts may arrive joined. Most protocols need you to read a set amount,
such as "4 bytes of length, then content of that length", so write a function like this.

```js
/** Makes a function that reads exactly `length` bytes. What arrives beyond that is used next time. @param {Socket} socket */
function exactReader(socket) {
  /** @type {Uint8Array} */
  let rest = new Uint8Array(0);
  /** @param {number} length */
  return async (length) => {
    const out = new Uint8Array(length);
    let filled = 0;
    while (filled < length) {
      if (rest.length === 0) {
        const chunk = await socket.read();
        if (chunk === null) throw new Error("The connection closed before everything arrived.");
        rest = chunk;
      }
      const part = rest.subarray(0, length - filled);
      out.set(part, filled);
      filled += part.length;
      rest = rest.subarray(part.length);
    }
    return out;
  };
}

/** For a server that writes the length of the content in the first 4 bytes, read like this. */
async function readMessage() {
  const socket = await baton.socket.connect({ host: "localhost", port: 7000 });
  try {
    const read = exactReader(socket);
    const length = new DataView((await read(4)).buffer).getUint32(0);
    // Don't just trust the length the server sent. Your extension stops if it goes over the memory limit.
    if (length > 1_000_000) throw new Error("The answer is too big.");
    return new TextDecoder().decode(await read(length));
  } finally {
    socket.close();
  }
}
```

### Encryption (TLS)

For a server that encrypts from the start, connect with `tls: true`. The certificate is checked by the rules of the operating system.

| `tls` setting | Meaning |
| --- | --- |
| `servername` | The name to check in the certificate. `host` by default. |
| `ca` | PEM text or `{ file: id }` from `baton.socket.pickPem()`. Only certificates issued by this certificate authority, or a certificate exactly like one you put here, are trusted. Use it for a server with a certificate you made yourself. |
| `cert` | The client's certificate (and any intermediates), as PEM text or `{ file: id }`. Must be given together with `key`. |
| `key` | The client's private key (unencrypted PEM: PKCS#8, PKCS#1 or SEC1), as text or `{ file: id }`. May be in the same file as `cert`. Must be given together with `cert`. |
| `alpn` | Application protocol names (ALPN) to offer, such as `["tds/8.0"]`. Up to 8, each 1–255 bytes ASCII. |
| `verify` | With `false`, the certificate is not checked. `true` by default. |

Each `ca`, `cert` or `key` text or file can be up to 100 KB. Private keys encrypted with a passphrase aren't supported — ask the user to save an unencrypted copy (`openssl pkey -in key.pem -out new.pem`).

**Don't use `verify: false`.** It still encrypts, but it does not check who is on the other side, so someone who intercepts the connection can pretend to be the server and see all
passwords and data. For a server with a certificate you made yourself, get that certificate (PEM) from the user and put it in `ca`.
The expiry date and the name are still checked then. If the address you connect to is not among the names in the certificate (`subjectAltName`), write a name that is there in `servername`.

#### Client certificates (mTLS) and `pickPem`

Private keys and `.pem`/`.key` files in the open folder are blocked from `files.read`. Instead, call `baton.socket.pickPem()` (needs the `socket` permission) so the user can choose a PEM file anywhere on the computer.
Baton validates the file, remembers it (up to 100 per extension, kept across restarts), and returns `{ id, name }` — the extension never sees the file's path or content. Pass `{ file: id }` as `ca`, `cert` or `key`. If the certificate and private key are in the same file, the user picks it once and you pass `{ file: id }` for both `cert` and `key`.

```js
/** Lets the user pick a client certificate and private key, then connects with mTLS. */
async function connectMtls() {
  const cert = await baton.socket.pickPem();
  const key = await baton.socket.pickPem();
  if (!cert || !key) return null;
  // You can keep cert.id and key.id in baton.storage to reuse them after a restart.
  return baton.socket.connect({
    host: "db.example.com",
    port: 5432,
    tls: { cert: { file: cert.id }, key: { file: key.id } },
  });
}
```

#### Starting TLS on an open connection

For protocols that start in plain text and switch to encryption, such as PostgreSQL, MySQL and SMTP, use `startTls`. It takes the same settings as `tls`, plus `wrap: "tds"` for SQL Server.
You can't call it while reading or sending, and you can't call `read` or `write` until it is done.

```js
/** Connects to PostgreSQL and switches to encryption. */
async function connectPostgres() {
  const socket = await baton.socket.connect({ host: "db.example.com", port: 5432 });
  try {
    // SSLRequest: length 8 and code 80877103. A server that supports it answers with the single letter "S" (1 byte).
    await socket.write(new Uint8Array([0, 0, 0, 8, 4, 210, 22, 47]));
    const reply = await socket.read();
    if (reply?.length !== 1 || reply[0] !== "S".charCodeAt(0)) throw new Error("The server doesn't support encryption.");
    await socket.startTls();
    return socket; // Encrypted from here on. Close it when you're done.
  } catch (error) {
    socket.close();
    throw error;
  }
}
```

#### SQL Server (TDS)

- **TDS 7.x**: open a plain socket, send a `PRELOGIN` packet requesting full encryption (`ENCRYPT_ON`), read the server's `PRELOGIN` reply, and call `await socket.startTls({ wrap: "tds" })`. Baton wraps the TLS 1.2 handshake inside TDS packets (`0x12`) and switches to plain TLS once the handshake finishes, so you can send `LOGIN7` and further TDS packets right after. "Encrypt only the login" isn't supported, so always request full encryption.
- **TDS 8.0 ("strict" encryption)**: connect with TLS from the first byte using `alpn: ["tds/8.0"]` — no plain `PRELOGIN` or `wrap` is needed.

```js
/** Connects to SQL Server over TDS 7.x (`wrap: "tds"`) or TDS 8.0 strict mode (`alpn`). @param {boolean} strict */
async function connectSqlServer(strict) {
  if (strict) {
    return baton.socket.connect({ host: "db.example.com", port: 1433, tls: { alpn: ["tds/8.0"] } });
  }
  const socket = await baton.socket.connect({ host: "db.example.com", port: 1433 });
  try {
    // Send a TDS PRELOGIN packet requesting ENCRYPT_ON and read the server's PRELOGIN reply.
    await socket.write(buildPreloginPacket());
    const reply = await socket.read();
    if (!reply) throw new Error("The server closed the connection during PRELOGIN.");
    await socket.startTls({ wrap: "tds" });
    // Plain TLS 1.2 from here on: send LOGIN7 and normal TDS packets.
    await socket.write(buildLogin7Packet());
    return socket;
  } catch (error) {
    socket.close();
    throw error;
  }
}

function buildPreloginPacket() { return new Uint8Array(0); }
function buildLogin7Packet() { return new Uint8Array(0); }
```

### Close when you're done

- Each extension can have up to 16 sockets, counted together with [app connections](#connecting-to-apps-on-this-computer). Even if the other side ended the connection or there was an error, you have to call `close` to free the place. Close in `finally`, as in the examples.
- All are closed when the extension stops (turned off, updated, reloaded, or Baton closed).

### Logging in with a password

`{{secret:name}}` is only replaced in the headers of HTTP requests. To log in over a socket, your extension has to read the value and send it or compute with it, so you need the
[`secrets.read`](#keeping-passwords) permission along with `secrets`. Use `baton.secrets.ask` to get it from the user, and only read the value when you log in.
Don't send a password over a connection that is not encrypted.

### npm packages

Packages that use Node's `net` and `tls` don't work as they are. Choose a pure JavaScript package that lets you swap the connection or that only deals with the protocol,
and build the connecting part with `baton.socket`.

### Finding servers by name (SRV and TXT)

Services like MongoDB Atlas (`mongodb+srv://`) advertise their servers and connection options in DNS SRV and TXT records. Look them up with `baton.dns.resolveSrv` and `baton.dns.resolveTxt` before connecting with `baton.socket`.

```js
/** Resolves a `mongodb+srv` host into its servers and TXT options. @param {string} host */
async function resolveMongoSrv(host) {
  const [srv, txt] = await Promise.all([
    baton.dns.resolveSrv(`_mongodb._tcp.${host}`),
    baton.dns.resolveTxt(host),
  ]);
  const servers = srv.map(({ name, port }) => ({ host: name, port }));
  const options = new URLSearchParams();
  for (const pieces of txt) {
    for (const [key, value] of new URLSearchParams(pieces.join(""))) {
      options.append(key, value);
    }
  }
  return { servers, options };
}
```

- `resolveSrv` returns records sorted by `priority`, then `name`, with lower-case host names and no trailing dot (the root `.` target is left out). `resolveTxt` returns each record as its list of string pieces, like Node.js: join them with `pieces.join("")`. Both return `[]` if no such records exist (including when the name does not exist).
- Both take an optional `{ timeout, signal }`. `timeout` is in milliseconds (10,000 by default, 60,000 at most), and `signal` is an `AbortSignal`.
- **Permissions**: DNS lookups use the `socket` permission — no separate permission is needed. Leading `_` labels (such as `_mongodb._tcp.` or `_dmarc.`) are ignored when checking the host name; the rest must be a normal domain name with at least two labels (not an IP address). A lookup is allowed if a pattern in `socket` matches that host regardless of port (for example `cluster0.abcde.mongodb.net:27017` or `*.abcde.mongodb.net:*`), or if `"ask"` is listed and the user allows it.
- **Connecting to SRV targets**: when an SRV lookup is allowed and the host name has at least three labels, every returned `target:port` under its parent domain (for example `*.abcde.mongodb.net` for `cluster0.abcde.mongodb.net`) can be opened with `baton.socket.connect` until the extension stops without asking again — up to 32 targets per lookup and 256 per run. That only covers public addresses: if a target points to this computer or a local network, Baton still asks (with `"ask"`) or refuses it.

## Local web server

With `baton.server` you open a web server that **only this computer** can reach. Use it to preview a site you made, to set up a fake API, or to make an address to come back to
after a login. You need the `server: true` permission, and `files.read` too to show files of the folder.

### Showing a folder

A button opens and closes a server that shows the `dist` folder.

```json
{
  "id": "site-preview",
  "name": "Site preview",
  "version": "0.1.0",
  "contributes": {
    "code": {
      "api": 1,
      "main": "main.js",
      "permissions": { "server": true, "files.read": ["dist/**"] }
    },
    "views": [{ "id": "site", "title": "Preview", "icon": "globe" }]
  }
}
```

```js
/** @type {Server | null} */
let server = null;

baton.views.provide("site", () => {
  if (!server) {
    const button = { label: "Start", command: "start" };
    return { body: { type: "message", text: "Opens a server that shows the dist folder.", button } };
  }
  return {
    toolbar: [{ label: "Stop", icon: "square", command: "stop" }],
    body: { type: "message", text: server.url, button: { label: "Open in browser", command: "open" } },
  };
});

baton.commands.on("start", async () => {
  if (server) return;
  server = await baton.server.start({ files: { dir: "dist", fallback: "index.html" } });
  await baton.views.refresh("site");
});
baton.commands.on("stop", async () => {
  await server?.close();
  server = null;
  await baton.views.refresh("site");
});
baton.commands.on("open", () => server && baton.ui.openUrl(server.url));
```

- `files` is `{ dir, fallback }`; without a `fallback`, you may write just a string such as `"dist"`. The whole folder is `""`. Writing `"./dist"` or `"dist/"` is an error.
- A folder that does not exist yet is fine. It is shown from the time it is created.
- The address of a folder sends the `index.html` inside it. The list of a folder is not shown.
- Baton sends the files itself, so there is no size limit and your extension is not kept busy.
- Files are looked up in **the folder that was open when the server was opened**. Opening another folder does not change the server.

### Answering yourself: `fetch`

`fetch` takes a web standard `Request` and returns a `Response`. `null` means "not mine".

```js
/** @type {Server | null} */
let api = null;
const todos = [{ id: 1, title: "Buy milk" }];

baton.commands.on("startApi", async () => {
  if (api) return;
  api = await baton.server.start({
    port: 4000,
    files: { dir: "public", fallback: "index.html" },
    async fetch(request) {
      const { pathname } = new URL(request.url);
      if (pathname !== "/api/todos") return null;
      if (request.method === "POST") {
        const { title } = await request.json();
        todos.push({ id: todos.length + 1, title: String(title) });
        return Response.json(todos, { status: 201 });
      }
      return Response.json(todos);
    },
  });
  await baton.ui.toast(`Waiting at ${api.url}.`);
});
```

A request is answered in this order.

1. `GET` and `HEAD` look for a **file** first.
2. If there is no file, or for another method, **`fetch`** is called.
3. If `fetch` returns `null` or there is none, a `GET` or `HEAD` with `text/html` in `Accept` gets the **`fallback`** file. This is for apps that handle addresses in the page (SPA).
4. If there is still nothing, it is a **404**.

If `fetch` throws an error, or returns something that is neither a `Response` nor `null`, the other side gets a 500 and the error stays in the [log](#logs-and-errors).
A `Response` can only be sent once, so make a new one for each request.

- **Fake API**: when you call it from a development server on another port, such as `localhost:5173`, the browser checks CORS. Baton adds no headers, so
  set `Access-Control-Allow-Origin` yourself and answer `OPTIONS` requests too.
- **Address to come back to after a login (OAuth)**: choose a port and register something like `http://127.0.0.1:4000/callback` with the service. Read the `code` of the address in `fetch`,
  and be sure to check that `state` is the same as the one you sent. Only the way where the browser comes back with a `GET` works.

### Ports

Without `port`, a free port is used. It may be different each time, so read the address from `server.url`. Only choose one between 1024 and 65535 when you have to write the address
down somewhere else. If the port is already in use, `start` throws an error.

### What is refused

- **Other devices**: the server only opens on `127.0.0.1`, so a phone on the same Wi-Fi can't reach it.
- **Other sites**: a request is refused if `Host` is not `127.0.0.1:port` or `localhost:port`. A request whose `Origin` is not `localhost` or `127.0.0.1` is refused too.
  Requests without an `Origin`, such as from `curl`, and opening a new page by clicking a link are accepted.
- **Files that must not be seen**: files outside the `files.read` permission, and [files that are always blocked](#rules-that-always-apply) such as `.env*`, get a 404, just like files that do not exist.

Browsers don't keep cookies apart by port. So the `Cookie` that `fetch` gets may include cookies set by other development servers on this computer.
Read only your own, and give your cookies names that don't collide.

### Close when you're done

- Each extension can have up to 4 servers. Call `close` to free a place. All are closed when the extension stops.
- Open servers are shown on the extension's page.
- A request body and an answer body can be up to 5 MB, and `fetch` has to answer within 30 seconds (504 after that). Up to 32 requests are answered at a time, and the rest wait.
- There are no WebSockets and no streaming yet.

## Connecting to apps on this computer

`baton.ipc.connect("discord")` connects to an app running on this computer. You have to list the app's name in the `ipc` permission of `extension.json`.

- **Only apps that Baton knows** work. For now that is only `"discord"`. You can't write an address or a file path; Baton decides where to connect.
- Baton will not connect, now or later, to things such as Docker, where a connection lets you run programs.
- You use what you get like a [socket](#sending-and-receiving): `read`, `write`, `for await`, `end`, `close` and `closed`. There is no `startTls`. Your extension implements the protocol itself.
- If the app is not running, `connect` throws an error.
- On Windows, the other side does not notice the end when you call `end`. Call `close` to finish.
- Each extension can have up to 16, counted together with sockets, and all are closed when the extension stops.

### Example: Discord activity status

First make an application on the [Discord developer site](https://discord.com/developers/applications) and put its **Application ID** in `CLIENT_ID`.
It is not a secret, so you may write it in the code. Discord's RPC documentation has a limit on who can use an application that was not approved (a list of testers),
so check it before you give your extension to others. For things that need a login or approval, Discord asks the user separately in its own window.

You talk to Discord in **frames**: the kind (`op`, unsigned 32-bit, little-endian), the number of bytes of the body (same format), and then JSON written in UTF-8.

| `op` | Meaning |
| --- | --- |
| 0 | Hello `{ v: 1, client_id }`. You send it first after connecting. The answer is a `READY` event |
| 1 | Commands and answers |
| 2 | Close |
| 3 / 4 | ping and pong. When a ping arrives, send a pong with the same body |

One `read` may give you only part of a frame, or several frames joined. The length counts bytes, not characters. Don't just trust the length you received; set a limit.

```json
{
  "id": "discord-activity",
  "name": "Discord activity status",
  "version": "0.1.0",
  "contributes": {
    "code": { "api": 1, "main": "main.js", "permissions": { "ipc": ["discord"], "editor.active": true, "background": true } },
    "views": [{ "id": "main", "title": "Discord", "icon": "message-square" }]
  }
}
```

```js
const CLIENT_ID = "123456789012345678"; // The Application ID of my application
// SET_ACTIVITY takes the process number of the program whose activity is shown. An extension can't know Baton's number, so write any number.
const PID = 1;
const OP = { hello: 0, frame: 1, close: 2, ping: 3, pong: 4 };
const MAX_BODY = 64 * 1024; // Longer answers are not accepted.
const started = Math.floor(Date.now() / 1000); // In seconds

// Both stay off until the user turns them on.
let share = false;
let showFile = false;
/** @type {string | null} */
let fileName = null;
/** @type {IpcConnection | null} */
let discord = null;
let ready = false;
let running = false;
let scheduled = false;
let lastSent = 0;
let nonce = 0;

/** @param {number} op @param {Uint8Array} body */
function frame(op, body) {
  const bytes = new Uint8Array(8 + body.length);
  const header = new DataView(bytes.buffer);
  header.setUint32(0, op, true);
  header.setUint32(4, body.length, true);
  bytes.set(body, 8);
  return bytes;
}

/** Puts pieces together, and splits what arrived joined. @param {IpcConnection} app */
async function* frames(app) {
  let rest = new Uint8Array(0);
  for await (const chunk of app) {
    const joined = new Uint8Array(rest.length + chunk.length);
    joined.set(rest);
    joined.set(chunk, rest.length);
    rest = joined;
    while (rest.length >= 8) {
      const header = new DataView(rest.buffer, rest.byteOffset);
      const length = header.getUint32(4, true);
      if (length > MAX_BODY) throw new Error("Discord's answer is too big.");
      if (rest.length < 8 + length) break;
      yield { op: header.getUint32(0, true), body: rest.subarray(8, 8 + length) };
      rest = rest.subarray(8 + length);
    }
  }
}

/** @param {IpcConnection} app @param {number} op @param {object} message */
const send = (app, op, message) => app.write(frame(op, new TextEncoder().encode(JSON.stringify(message))));

/** Without `activity`, this clears the activity. @param {IpcConnection} app @param {object} [activity] */
const setActivity = (app, activity) =>
  send(app, OP.frame, { cmd: "SET_ACTIVITY", args: { pid: PID, activity }, nonce: String(++nonce) });

// Even if you go through files quickly, send only once every 5 seconds, with the values at the time of sending.
function update() {
  if (scheduled) return;
  scheduled = true;
  setTimeout(() => {
    scheduled = false;
    if (!share || !ready || !discord) return;
    lastSent = Date.now();
    const state = showFile && fileName ? fileName.slice(0, 100) : undefined;
    const activity = { details: "Working in Baton", state, timestamps: { start: started } };
    setActivity(discord, activity).catch((error) => console.warn(error));
  }, Math.max(0, lastSent + 5000 - Date.now()));
}

// Keeps the connection while it is turned on.
async function run() {
  if (running) return;
  running = true;
  while (share) {
    /** @type {IpcConnection | null} */
    let app = null;
    try {
      app = await baton.ipc.connect("discord", { timeout: 5000 });
      if (!share) break; // Turned off while connecting.
      discord = app;
      await send(app, OP.hello, { v: 1, client_id: CLIENT_ID });
      for await (const { op, body } of frames(app)) {
        if (op === OP.ping) await app.write(frame(OP.pong, body));
        if (op === OP.close) {
          console.warn("Discord closed the connection:", new TextDecoder().decode(body));
          break;
        }
        if (op !== OP.frame) continue;
        const { evt, data } = JSON.parse(new TextDecoder().decode(body));
        if (evt === "READY") {
          ready = true;
          update();
        } else if (evt === "ERROR") {
          console.warn("Discord:", data?.message);
        }
      }
    } catch (error) {
      if (share) console.log(String(error)); // You also get here when Discord is not running.
    } finally {
      ready = false;
      discord = null;
      app?.close();
    }
    // Connects again if Discord is started later or restarted. Don't keep trying without a pause.
    if (share) await new Promise((resolve) => setTimeout(() => resolve(null), 15_000));
  }
  running = false;
}

/** @param {ActiveFile | null} file */
const nameOf = (file) => file?.path.split("/").pop() ?? null;

baton.editor.onChange((file) => {
  fileName = nameOf(file);
  update();
});

const loaded = (async () => {
  share = (await baton.storage.get("share")) === true;
  showFile = (await baton.storage.get("showFile")) === true;
  fileName = nameOf(await baton.editor.active().catch(() => null));
  run();
})();

baton.views.provide("main", async () => {
  await loaded;
  const change = { command: "choose" };
  return {
    body: {
      type: "form",
      fields: [
        { type: "note", text: "When this is on, other people on Discord see your activity. If you turn on the file name, they see that too." },
        { type: "check", id: "share", label: "Show activity on Discord", value: share, change },
        { type: "check", id: "showFile", label: "Also show the name of the open file", value: showFile, change },
      ],
    },
  };
});

baton.commands.on("choose", async (args, { values }) => {
  share = values.share === true;
  showFile = values.showFile === true;
  await baton.storage.set("share", share);
  await baton.storage.set("showFile", showFile);
  if (share) {
    run();
    update();
  } else if (discord) {
    // Clear the activity and close.
    const app = discord;
    if (ready) await setActivity(app).catch((error) => console.warn(error));
    app.close();
  }
});
```

- Because of the `background` permission, it [starts by itself](#working-while-its-views-are-closed) when you start Baton. Once you have turned it on, your activity is shown without opening the view.
  If you don't allow this permission, you have to open the view once after starting Baton.
- A file name may also hold something you don't want others to know. Let users turn it on themselves, as in the example.

## Notices and dialogs

All of them start with the extension's name. Dialogs only work when a folder is open.

```js
baton.commands.on("rename", async () => {
  const name = await baton.ui.input({ title: "New name", value: "Current name", placeholder: "Name" });
  if (!name) return; // null if canceled, "" if confirmed while empty.
  const yes = await baton.ui.confirm({
    title: `Rename to "${name}"?`,
    text: "This can't be undone.",
    ok: "Rename",
    danger: true,
  });
  if (yes) await baton.ui.toast("Renamed.", { tone: "ok" });
});
```

The `tone` of a notice only changes its look when it is `ok`, `warn` or `danger`.

`baton.ui.openUrl(url)` opens an `http` or `https` address in the default browser. It needs no permission. A [server this extension opened](#local-web-server) opens right away;
other addresses could carry content out, so Baton shows the address and asks **every time**. It returns `true` when opened and `false` when canceled.

## Opening files

The `open: { path, line }` of a row is the easiest way. In code, open a file like this. Write the path from the open folder, and count lines from 1.

```js
baton.commands.on("openReadme", async () => {
  try {
    await baton.editor.open("README.md", { line: 1 });
  } catch (error) {
    await baton.ui.toast("There is no README.md.", { tone: "warn" });
  }
});
```

Opening a file needs no permission. To read its content, you need the [`files.read` permission](#reading-and-writing-files).

## When the folder changes

`baton.workspace.name` is the name of the open folder, or `null` if there is none. The full path is not given.
When the folder changes, `baton.storage.workspace` becomes that of the new folder, and Baton asks the visible views again. So if your view function reads the storage
each time, you have nothing else to do. If you keep values of a folder in variables, empty them in `onChange`.

```js
/** @type {string[] | null} */
let cache = null;
const stop = baton.workspace.onChange((name) => {
  cache = null;
  console.log("The folder changed:", name);
});
// Call stop() to stop being told.
```

## Baton's language

`baton.language` is the language Baton shows (a BCP 47 tag such as `"ko"` or `"pt-BR"`). It is `"en"` when no language pack is used. Baton restarts when the language
is changed, so reading it once is enough. Show the texts of your extension in this language. The name and description in `extension.json` do not change.

```js
const texts = {
  en: { empty: "Nothing here yet" },
  ko: { empty: "아직 아무것도 없어요" },
};
const text = baton.language.startsWith("ko") ? texts.ko : texts.en;
baton.views.provide("main", () => ({ body: { type: "message", text: text.empty } }));
```

## Logs and errors

`console.log`, `warn`, `error` and errors are shown in the **Log** of the page you get when you click the extension in the **Extensions** tab. It keeps the last 200 entries, up to 4,000 characters each.
**Copy** copies all of them. The log stays when the extension is loaded again, and is gone when you close Baton.

| Where the error happened | Where you see it |
| --- | --- |
| While running `main.js` | The reason and **Restart** in the view, and the log |
| In a view function | The reason in that view (what was shown before stays), and the log |
| A view function returned a value in the wrong form | The reason in that view, and the log |
| In a command run from a button, a row or the palette | A notice, and the log |
| In a timer or in a promise you did not `await` | The log |

If a request of `baton` fails, it throws an `Error` that says why. `main.js:12:3` in the log is the line and column number. It says `main.js` even if your start file has another name.

## Limits

| What | Limit | If you go over |
| --- | --- | --- |
| Time computing without a break | 2 seconds | The extension stops |
| Memory | 64 MB | The extension stops |
| Log entries and requests (storage, notices, refresh and so on) | 1,000 per second together | The extension stops |
| Answer of a view function | 30 seconds | An error is shown in the view |
| A command (including time waiting for dialogs) | 10 minutes | An error is shown as a notice |
| Data sent or received at once (JSON) | 8 MB | That request or view fails |
| Rows of a view (the `children` of a list and the rows of a table all together) | 20,000 | The rest are left out |
| Depth of rows | 16 levels | Deeper rows are left out |
| One text of a view (title, name, message, cell of a table and so on) | 1,000 characters | It is cut off |
| `toolbar` / `actions` / `menu` | 6 / 3 / 30 | The rest are left out |
| Inputs of a form (including `row`) / `buttons` / options of a select | 100 / 6 / 1,000 | The rest are left out |
| Text of an input | 100,000 characters; 1,000 characters for the `value` you send to a one-line input | It is cut off |
| Text of `code` (including edited text) / text of `markdown` | 1,000,000 / 200,000 characters | It is cut off |
| Completions in one answer | 5,000 | The rest are left out |
| `label` or `detail` of a completion / `insert` or `info` | 500 / 20,000 characters | It is cut off |
| `triggers` of a `code` | 20, one character each | The others are left out |
| Columns of a table / column width | 100 / 40 to 1,000 pixels | Extra columns and cells are left out, and the width is adjusted |
| `split` inside `split` | Three levels | Deeper parts are not shown |
| Refreshing a view | Once every 0.1 seconds | Calls are collected and done once |
| Notices | 3 in 10 seconds | Not shown, only kept in the log |
| `views.open`, `editor.open`, `confirm`, `input` | 15 in 30 seconds together | The request fails |
| Waiting dialogs | 5 | The request fails |
| One store | 5 MB | Saving fails and the old value stays |
| `key` of a tab / `params` to bring back | 256 bytes / 64 KB | The tab can't be opened / the tab does not come back |
| Timers | 1,024 at once | `setTimeout` throws an error |
| One file for `files.read` / `files.write` | 1 MB | The request fails |
| Files being saved with `files.saveAs` | 4 at once, up to 4 GB each (sent in parts of 1 MB) | `saveAs` or `write` fails |
| Body sent / body received by `fetch` | 5 MB / 5 MB | The request fails |
| `fetch` requests sent at the same time | 6 | The rest wait in order |
| `timeout` of `fetch` | 30 seconds by default, 120 seconds at most | The request fails |
| `timeout` of `socket.connect` and `ipc.connect` | 30 seconds by default, 120 seconds at most | The connection fails |
| Open or connecting sockets and app connections | 16 together | `connect` fails |
| One `read` of a socket or app connection | 64 KB | The rest comes with the next `read` |
| `write` of a socket or app connection | Sent in parts of 1 MB | Any size within the memory limit |
| TLS `ca`, `cert`, `key` (PEM text or file) | 100 KB each | `connect`, `startTls` or `pickPem` fails |
| TLS `alpn` protocols | Up to 8, 1–255 ASCII bytes each | `connect` or `startTls` fails |
| Remembered PEM files from `socket.pickPem` | 100 per extension | The oldest is forgotten |
| `baton.dns` lookups at once / waiting | 4 / 64 | Up to 64 wait in order; beyond that, the call fails |
| `timeout` of `baton.dns` | 10 seconds by default, 60 seconds at most | The lookup fails |
| Records / total size of one DNS answer | 100 / 64 KB | The lookup fails |
| SRV targets allowed for `socket.connect` | 32 per lookup, 256 per run | Extra targets need their own permission |
| Open or opening servers | 4 | `start` fails |
| `fetch` calls a server answers at once | 32 | The rest wait in order |
| Body a server's `fetch` receives / answers | 5 MB / 5 MB | The request is refused / 500 |
| Headers of the `Response` a server's `fetch` answers | 64 KB in total | 500 |
| Answer of a server's `fetch` | 30 seconds | 504 |
| `files.list` | 5,000 by default, 20,000 at most | The rest are left out |
| Open SQLite databases | 8 | `open` fails |
| Waiting requests per SQLite database | 16 | The request fails |
| `limit` / reply size of `sqlite.query` | 1,000 by default (20,000 at most) / ~4 MB | `more` becomes `true` (first row over ~4 MB fails) |
| `timeout` of `sqlite.query` and `sqlite.exec` | 30 seconds by default, 10 minutes at most | The query is canceled and fails |
| Length of one SQL statement or script | 1 MB | The request fails |
| `files.search` | 200 matches by default, 2,000 at most | The rest are left out |
| One line in `files.search` | 500 characters | It is cut off |
| `git.log` | 50 by default, 200 at most | Get the next ones with `skip` |
| Files loaded from a folder | 1 MB each; 500 files and 30 MB in total | Large files are left out; over the total, it can't be loaded |

Split long computations into parts, and take a break between them with `await new Promise((resolve) => setTimeout(() => resolve(null)))`. The 2 seconds are counted again after each break.

## TypeScript and npm packages

Thanks to `// @ts-check` and `baton.d.ts`, your editor shows mistakes in `main.js` without TypeScript. To split your code into files or to use npm packages, bundle them into one.
Baton only runs the one start file, and can't load other files with `import` or `require`.

1. In the extension folder, run `npm init -y` and `npm install --save-dev --save-exact esbuild typescript`. `--save-exact` pins the versions.
2. Move the code to `src/main.ts`, and delete `main.js` and `jsconfig.json`.
3. Make a `tsconfig.json`. With `lib` and `types` set like this, your editor tells you when you use DOM or Node features that extensions don't have.

   ```json
   {
     "compilerOptions": {
       "strict": true,
       "target": "ES2023",
       "lib": ["ES2023"],
       "types": [],
       "module": "ESNext",
       "moduleResolution": "bundler",
       "noEmit": true
     },
     "include": ["src", "baton.d.ts"]
   }
   ```

4. Change `main` in `extension.json` to `"dist/main.js"`.
5. Keep this command running: it bundles each time you save, and Baton loads the result again.

   ```sh
   npx esbuild src/main.ts --bundle --format=iife --target=es2023 --outfile=dist/main.js --watch
   ```

   esbuild does not check types, so run `npx tsc` now and then too.

Good to know
- Don't use `--minify`. The line numbers in the log would make no sense, and it is hard for others to check your code.
- If you don't want Korean and other non-ASCII text to turn into things like `\uD55C`, add `--charset=utf8`.
- Packages that use features built into Node, such as `fs`, `net` and `child_process`, can't be used as they are. You get "Could not resolve" when bundling.
  A package that only uses `net` or `tls` (a database driver, for example) may work if you replace its connecting part with [`baton.socket`](#connecting-to-a-server-directly-sockets). There is no `Buffer`.
- Of the things browsers have, `fetch`, `URL`, `TextEncoder` and others [are there](#what-is-there-and-what-is-not); `FormData`, `Blob`, `crypto` and `structuredClone` are not.
- There is no `Intl`, so `toLocaleString("ko-KR")` does not give the Korean format. Format dates and numbers yourself.
- You can't use `await` at the top level of a file. Use it inside a function.

## Publishing

Baton's extension list comes from the repository [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions). To add yours:

1. Set `publisher` to your GitHub name, `homepage` to your public source repository, `license`, and `baton` to the oldest version it works with.
2. Fork that repository, copy `extension.json`, the start file, `README.md` and `LICENSE` into a folder named like the `id`, and open a pull request.
3. We read the code and try it before merging. The [rules](https://github.com/Baton-IDE/extensions/blob/main/CONTRIBUTING.md#extensions-with-code-contributescode) say what we look at.

For an update, raise `version` and open another pull request.

## What is blocked on purpose

An extension runs apart from Baton and has no way out other than what `baton` gives it. So what is written in this guide is everything an extension can do.

- **Never possible**: running programs on the computer, seeing accounts and tokens, reading conversations, sending messages to agents, answering permission requests for the user,
  typing into the terminal, seeing the data of other extensions, drawing with HTML.
- **Needs the user's [permission](#permissions)**: reading and writing files, reading the Git log and the edit history, knowing the open file, sending web requests, connecting to a server directly, opening a web server on this computer, connecting to apps on this computer (Discord), keeping passwords, keeping on working without a view being opened.
- **Planned for later**: a search box and badges in lists, child rows that load when expanded.

The plan is in [DESIGN.md](../../../extensions/DESIGN.md) (in Korean) and may change.

## Icon names

If you use another name, the default icon is shown.

`a-large-small` `arrow-down` `arrow-down-to-line` `arrow-left` `arrow-left-right` `arrow-right` `arrow-up`
`arrow-up-from-line` `asterisk` `atom` `ban` `battery` `battery-charging` `battery-full` `battery-low`
`battery-medium` `battery-warning` `bell` `blocks` `book-open` `bot` `braces` `building-2` `calendar` `case-sensitive`
`chart-pie` `check` `chevron-down` `chevron-left` `chevron-right` `chevron-up` `chevrons-down-up` `chevrons-up-down`
`circle-alert` `circle-check` `circle-user` `circle-x` `clock` `close` `cloud-download` `columns-2` `copy` `cpu`
`dash` `delete` `download` `ellipsis` `ellipsis-vertical` `external-link` `eye` `eye-off` `file` `file-braces`
`file-code-corner` `file-diff` `file-pen` `file-plus` `file-text` `files` `film` `folder` `folder-closed`
`folder-open` `folder-plus` `frame` `gallery-vertical-end` `git-branch` `git-commit-horizontal` `github` `globe`
`hard-drive` `heart` `heart-off` `image` `inbox` `info` `inspector` `layers` `layout-dashboard` `list-checks` `loader`
`loader-circle` `lock` `log-in` `map` `maximize` `memory-stick` `menu` `message-circle-question-mark` `message-square`
`mic` `minimize` `minus` `moon` `network` `palette` `panel-bottom` `panel-bottom-open` `panel-left` `panel-left-close`
`panel-left-open` `panel-right` `panel-right-close` `panel-right-open` `paperclip` `pause` `pencil` `play` `plug`
`plus` `redo` `redo-2` `refresh-cw` `regex` `replace` `replace-all` `resize-corner` `rotate-cw` `rows-2` `search`
`settings` `settings-2` `shield-check` `sliders-horizontal` `sort-ascending` `sort-descending` `square`
`square-terminal` `star` `star-fill` `star-off` `sun` `tally-1` `terminal` `text-wrap` `thumbs-down` `thumbs-up`
`trash` `triangle-alert` `undo` `undo-2` `upload` `user` `users` `whole-word` `window-close` `window-maximize`
`window-minimize` `window-restore` `workflow` `wrench`
