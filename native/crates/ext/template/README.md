# __NAME__

A Baton extension. It starts as an example that keeps notes for each folder you open. It works as it is, without a build.

1. Click the **+** button at the top of Baton's **Extensions** tab and choose this folder. Skip this if it is already listed under Installed.
2. Click the new icon in the sidebar and add a note.
3. Change any text in `main.js` and save. The view changes about 1 second later.
4. To add a view or a command, list it in `extension.json` too. The name and the icon are also changed there.
5. Text you write with `console.log`, and errors, are in the **Log** of the page you get when you click this extension in the **Extensions** tab.
6. `baton.d.ts` is used by your editor for autocomplete and checks. Leave it as it is.
7. Everything you can use is in the [guide to making extensions](https://github.com/Baton-IDE/Baton/blob/main/native/crates/ext/GUIDE.md).
