# Translating Baton

Baton's texts are English in the code. Every other language is a language pack: an extension with one JSON file.

1. Copy `en.json` to `<language>.json` and set `"language"` to your language's tag, such as `ko`, `pt-BR` or `zh-Hant`. (`npm run texts` writes
   `en.json`; don't change it by hand. `components.json` is where its `gpui_component.` part comes from.)
2. Translate the **values**. The keys stay English: they are how Baton finds a text. What you leave out is shown in English.

```json
{
  "language": "ko",
  "texts": {
    "Open folder…": "폴더 열기…",
    "Deleted “{name}”.": "“{name}”을(를) 지웠어요.",
    "{n} files": { "other": "파일 {n}개" },
    "git state|Open": "열림",
    "gpui_component.Table.SortBy": "%{column} 기준 정렬"
  }
}
```

- **Placeholders** like `{name}` are filled in by Baton. Keep each one, spelled the same, wherever your sentence needs it. `{{` and `}}` are
  plain braces. A text with a placeholder that the English doesn't have is ignored.
- **Plural forms**: a value with `one` and `other` depends on the number `{n}`. Give the forms your language has, by their
  [CLDR](https://www.unicode.org/cldr/charts/latest/supplemental/language_plural_rules.html) names: `zero`, `one`, `two`, `few`, `many`, `other`.
  `other` is required, and stands in for any that is missing.
- **`context|Text`**: the same English meaning different things. Translate only the text; the part before the `|` tells where it is used.
- **`extension|…`**: descriptions of extensions in the registry. They aren't in `en.json`; add those you like, spelled as in the registry.
- **`gpui_component.…`**: texts of the UI library. Their placeholders are written `%{name}`; keep the `%`.

## Trying it

Put the file in a folder of its own with an `extension.json`:

```json
{
  "id": "my-translation",
  "name": "한국어",
  "version": "1.0.0",
  "contributes": {
    "translations": [{ "language": "ko", "name": "한국어", "path": "ko.json" }]
  }
}
```

In Baton, open Extensions, press `+` (load from folder) and choose the folder. Then choose the language in Settings → Appearance and restart.
Baton reads a saved file by itself, but shows it only after the next restart.

`node scripts/native-texts.mjs --pack <file>` lists what is missing, no longer used, or has the wrong placeholders.

To have Baton offer the language to people whose system uses it, add `offer`, `accept` and `dismiss` in your language; see “언어 팩” in
[extensions/DESIGN.md](../../extensions/DESIGN.md). Packs are published in [Baton-IDE/extensions](https://github.com/Baton-IDE/extensions).
