// The texts of the native app that can be translated (`src-tauri/crates/i18n`).
//   node scripts/native-texts.mjs                 writes native/locales/en.json, the file translators copy
//   node scripts/native-texts.mjs --check         fails when that file is out of date
//   node scripts/native-texts.mjs --pack ko.json  what a translation lacks, and what it has too much
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
export const CATALOG = join(ROOT, "native/locales/en.json");
const SOURCES = ["native/src", "native/crates", "src-tauri/crates"];
/** Texts of gpui-component, by their id there. */
const COMPONENTS = join(ROOT, "native/locales/components.json");
const PREFIX = "gpui_component.";
/** Descriptions of extensions in the registry, by their English: not in the code. */
const EXTENSIONS = "extension|";

export function unescapeRust(text) {
  return text.replace(/\\\r?\n\s*/g, "").replace(/\\u\{([0-9a-fA-F]+)\}|\\x([0-9a-fA-F]{2})|\\(.)/gs, (_, code, hex, one) =>
    code || hex ? String.fromCodePoint(parseInt(code ?? hex, 16)) : ({ n: "\n", t: "\t", r: "\r", 0: "\0" }[one] ?? one),
  );
}

/** The string literals of a Rust file, and the file with comments, characters and the insides of strings blanked. */
export function lexRust(source) {
  const blanked = source.split("");
  const blank = (from, to) => {
    for (let i = from; i < to; i++) if (blanked[i] !== "\n") blanked[i] = " ";
  };
  const strings = [];
  const token = /\/\/[^\n]*|\/\*[\s\S]*?\*\/|(?<![A-Za-z0-9_])b?r(#*)"[\s\S]*?"\1(?!#)|"(?:\\[\s\S]|[^"\\])*"|'(?:\\u\{[^}]*\}|\\.|[^\\'])'/g;
  for (const match of source.matchAll(token)) {
    const [text] = match;
    const [from, to] = [match.index, match.index + text.length];
    blank(from, to);
    if (text.startsWith("/") || text.startsWith("'")) continue;
    blanked[from] = blanked[to - 1] = '"';
    const raw = /^b?r(#*)"/.exec(text);
    const value = raw ? text.slice(raw[0].length, -1 - raw[1].length) : unescapeRust(text.slice(1, -1));
    strings.push({ from, to, value });
  }
  return { strings, blanked: blanked.join("") };
}

/** Where the unit tests of a file are: `[from, to]` each. */
export function testRegions(blanked) {
  const regions = [];
  const start = /#\[cfg\((?:all\()?test\b[^\]]*\]\s*(?:pub(?:\([^)]*\))?\s+)?(?:mod|fn|impl)\b[^{;]*\{/g;
  for (const match of blanked.matchAll(start)) {
    let depth = 1;
    let at = match.index + match[0].length;
    for (; at < blanked.length && depth > 0; at++) depth += blanked[at] === "{" ? 1 : blanked[at] === "}" ? -1 : 0;
    regions.push([match.index, at]);
  }
  return regions;
}

/** The texts in one file: `{ key: "English" | { one, other } }`. */
export function textsOf(source) {
  const { strings, blanked } = lexRust(source);
  const tests = testRegions(blanked);
  const at = new Map(strings.map((string) => [string.from, string]));
  const next = (from) => at.get(from + /^[\s,]*/.exec(blanked.slice(from))[0].length);
  const texts = {};
  for (const match of blanked.matchAll(/(?<![A-Za-z0-9_!])(t|tc|mark|tn)!\s*\(/g)) {
    if (tests.some(([from, to]) => from <= match.index && match.index < to)) continue;
    let from = match.index + match[0].length;
    if (match[1] === "tn") {
      // Past the number, which may be any expression.
      for (let depth = 0; from < blanked.length; from++) {
        if (depth === 0 && blanked[from] === ",") break;
        depth += "([{".includes(blanked[from]) ? 1 : ")]}".includes(blanked[from]) ? -1 : 0;
      }
    }
    const first = next(from);
    if (!first) continue;
    const second = match[1] === "tc" || match[1] === "tn" ? next(first.to) : undefined;
    if (match[1] === "tn" && second) texts[second.value] = { one: first.value, other: second.value };
    else if (match[1] === "tc" && second) texts[`${first.value}|${second.value}`] = second.value;
    else texts[first.value] ??= first.value;
  }
  return texts;
}

function rustFiles(folder) {
  return readdirSync(folder, { withFileTypes: true }).flatMap((entry) => {
    const path = join(folder, entry.name);
    if (entry.isDirectory()) return ["target", "tests", "examples", "i18n"].includes(entry.name) ? [] : rustFiles(path);
    return entry.name.endsWith(".rs") && !/(^|_)tests\.rs$/.test(entry.name) ? [path] : [];
  });
}

export const sources = () =>
  SOURCES.flatMap((folder) => rustFiles(join(ROOT, folder))).map((path) => ({
    path: relative(ROOT, path).replaceAll("\\", "/"),
    source: readFileSync(path, "utf8"),
  }));

export function catalog() {
  const texts = {};
  for (const { source } of sources()) {
    for (const [key, text] of Object.entries(textsOf(source))) if (typeof text === "object" || !texts[key]) texts[key] = text;
  }
  let components = {};
  try {
    components = JSON.parse(readFileSync(COMPONENTS, "utf8"));
  } catch {
    // None yet.
  }
  for (const [id, text] of Object.entries(components)) texts[PREFIX + id] = text;
  const sorted = Object.keys(texts).sort((a, b) => (a < b ? -1 : 1)).map((key) => [key, texts[key]]);
  return { language: "en", texts: Object.fromEntries(sorted) };
}

const placeholders = (text) => [...text.replaceAll("{{", "").matchAll(/\{([^{}]*)\}/g)].map((match) => match[1]).sort();

/** What is wrong with a translation: missing, unused and broken (placeholders that differ) keys. */
export function comparePack(pack, base) {
  const own = pack.texts ?? {};
  const forms = (text) => (typeof text === "string" ? { other: text } : (text ?? {}));
  const missing = Object.keys(base.texts).filter((key) => !own[key]);
  const unused = Object.keys(own).filter((key) => !(key in base.texts) && !key.startsWith(EXTENSIONS));
  const broken = Object.keys(own).filter((key) => {
    if (!(key in base.texts) || key.startsWith(PREFIX)) return false;
    const wanted = placeholders(forms(base.texts[key]).other);
    const has = placeholders(String(forms(own[key]).other ?? ""));
    return wanted.join() !== has.join();
  });
  return { missing, unused, broken };
}

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const [option, file] = process.argv.slice(2);
  const base = catalog();
  if (option === "--pack") {
    const { missing, unused, broken } = comparePack(JSON.parse(readFileSync(file, "utf8")), base);
    for (const [name, keys] of Object.entries({ missing, unused, broken })) {
      console.log(`${name}: ${keys.length}`);
      for (const key of keys) console.log(`  ${JSON.stringify(key)}`);
    }
    process.exitCode = broken.length ? 1 : 0;
  } else if (option === "--check") {
    if (readFileSync(CATALOG, "utf8").replaceAll("\r\n", "\n") !== json(base)) {
      console.error("native/locales/en.json is out of date: run `npm run texts`.");
      process.exitCode = 1;
    }
  } else {
    writeFileSync(CATALOG, json(base));
    console.log(`${Object.keys(base.texts).length} texts`);
  }
}
