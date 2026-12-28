// @ts-check
// An example that keeps notes for each folder you open. Change and save it, and Baton loads it again right away.
// An extension only returns what to show, as data, and Baton draws it.

/** @typedef {{ id: string, text: string, pinned: boolean }} Note */

// ---- Storage ----
// storage.workspace is separate for each open folder. To share values between all folders, use baton.storage.

/** @returns {Promise<Note[]>} */
async function loadNotes() {
  return (await baton.storage.workspace.get("notes")) ?? [];
}

/**
 * Changes the notes, saves them and asks for the views to be drawn again.
 * @param {(notes: Note[]) => Note[]} change
 */
async function changeNotes(change) {
  await baton.storage.workspace.set("notes", change(await loadNotes()));
  await baton.views.refresh("notes");
  await baton.views.refresh("detail"); // Without a key, all open tabs are drawn again.
}

// ---- Sidebar view ----
// "notes" is the id listed in views of extension.json. This function is called when the view is shown and on every refresh.

baton.views.provide("notes", async () => {
  const notes = await loadNotes();
  if (notes.length === 0) {
    const button = { label: "Add note", command: "add" };
    return { body: { type: "message", text: "There are no notes in this folder yet.", button } };
  }
  const pinned = notes.filter((note) => note.pinned);
  const others = notes.filter((note) => !note.pinned);
  return {
    toolbar: [{ icon: "plus", label: "Add note", command: "add" }],
    body: {
      type: "list",
      sections: [
        { id: "pinned", title: "Pinned", rows: pinned.map(noteRow) },
        { id: "others", title: "Notes", rows: others.map(noteRow) },
      ].filter((section) => section.rows.length > 0),
    },
  };
});

/**
 * @param {Note} note
 * @returns {Row}
 */
function noteRow(note) {
  const args = { id: note.id }; // The command function gets this value when a button is clicked.
  const pin = note.pinned ? "Unpin" : "Pin";
  return {
    id: note.id, // Use a value that does not change, so it is the same row when drawn again.
    title: note.text,
    icon: note.pinned ? "star-fill" : "file-text",
    tone: note.pinned ? "accent" : "normal",
    // A click on the row opens a tab. With the same key, it goes to the tab already open.
    open: { view: "detail", key: note.id, title: note.text, params: args },
    // Buttons shown on hover, and the right-click menu.
    actions: [{ icon: note.pinned ? "star-off" : "star", label: pin, command: "pin", args }],
    menu: [
      { label: "Edit", command: "edit", args },
      { label: pin, command: "pin", args },
      { label: "Delete", command: "remove", args, danger: true },
    ],
  };
}

// ---- Tab view ----
// Gets the params given when the tab was opened. A tab that comes back after Baton restarts gets the same value.

baton.views.provide("detail", async ({ params }) => {
  const note = (await loadNotes()).find((one) => one.id === params.id);
  if (!note) return { body: { type: "message", text: "This note is not in this folder." } };
  return {
    title: note.text,
    toolbar: [{ icon: "pencil", label: "Edit", command: "edit", args: params }],
    body: {
      type: "list",
      rows: [
        { id: "text", icon: "file-text", title: "Text", subtitle: note.text },
        { id: "pinned", icon: "star", title: "Pinned", subtitle: note.pinned ? "Yes" : "No" },
      ],
    },
  };
});

// ---- Commands ----
// The command of a button, row or menu comes here. "add" is also in commands of extension.json, so the command palette shows it.

baton.commands.on("add", async () => {
  const text = await baton.ui.input({ title: "New note", placeholder: "e.g. Things to check before a release" });
  if (!text) return; // null if canceled, "" if confirmed while empty.
  const note = { id: String(Date.now()), text, pinned: false };
  await changeNotes((notes) => [note, ...notes]);
  console.log("Added a note:", note); // Shown in the "Log" of the extension's page.
  await baton.ui.toast("Note added.", { tone: "ok" });
});

baton.commands.on("edit", async ({ id }) => {
  const note = (await loadNotes()).find((one) => one.id === id);
  const text = note && (await baton.ui.input({ title: "Edit note", value: note.text }));
  if (text) await changeNotes((notes) => notes.map((one) => (one.id === id ? { ...one, text } : one)));
});

baton.commands.on("pin", ({ id }) =>
  changeNotes((notes) => notes.map((one) => (one.id === id ? { ...one, pinned: !one.pinned } : one))),
);

baton.commands.on("remove", async ({ id }) => {
  const yes = await baton.ui.confirm({ title: "Delete this note?", ok: "Delete", danger: true });
  if (yes) await changeNotes((notes) => notes.filter((one) => one.id !== id));
});
