import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
// @ts-expect-error a plain script without types
import { CATALOG, catalog, comparePack, lexRust, sources, testRegions, textsOf } from "./native-texts.mjs";

describe("native texts", () => {
  it("finds the texts of every macro", () => {
    const source = String.raw`
      // t!("in a comment")
      const TITLE: &str = mark!("Settings");
      fn f() {
        t!("Open \"it\"\u{2026}");
        t!(
          "Close {name}",
          name = other.len(),
        );
        tn!(files.iter().filter(|f| f.is(',', "x")).count(), "{n} file", "{n} files", name);
        tc!("git state", "Open");
        assert!("no text");
        format!("not {this}");
      }
      #[cfg(test)]
      mod tests {
        fn t() { let brace = '{'; t!("in a test"); }
      }
      fn after() { t!(r#"raw "text""#); }
    `;
    expect(textsOf(source)).toEqual({
      Settings: "Settings",
      'Open "it"…': 'Open "it"…',
      "Close {name}": "Close {name}",
      "{n} files": { one: "{n} file", other: "{n} files" },
      "git state|Open": "Open",
      'raw "text"': 'raw "text"',
    });
  });

  it("tells what a translation lacks", () => {
    const base = { texts: { A: "A", "B {x}": "B {x}", "{n} files": { one: "{n} file", other: "{n} files" }, "gpui_component.C": "%{a}" } };
    const pack = { texts: { "B {x}": "b", "{n} files": { other: "파일 {n}개" }, D: "d", "extension|E": "e" } };
    expect(comparePack(pack, base)).toEqual({ missing: ["A", "gpui_component.C"], unused: ["D"], broken: ["B {x}"] });
  });

  it("has an up-to-date native/locales/en.json (npm run texts)", () => {
    expect(JSON.parse(readFileSync(CATALOG, "utf8"))).toEqual(catalog());
  });

  // A Korean text in the code would be shown to everyone, whatever their language.
  it("leaves no Korean in the code but what is listed here", () => {
    const allowed: Record<string, string[]> = {
      // Test material of `--bench`.
      "native/src/bench.rs": ["let value = compute(42); // 한글 주석\n", "측정", "조각 {i} **굵게** "],
      // Saved by versions that were only Korean.
      "native/src/history.rs": ["나"],
      "native/src/notify.rs": ["새 대화", "대화"],
      "native/crates/model/src/team.rs": ["새 대화"],
      "native/crates/model/src/types.rs": ["작업 중에 전달됨"],
    };
    const found: string[] = [];
    for (const { path, source } of sources() as { path: string; source: string }[]) {
      const { strings, blanked } = lexRust(source);
      // What older versions wrote into agents.json.
      const stored = path.endsWith("core/src/agents.rs") ? source.indexOf("const STORED_TEXTS") : Infinity;
      const tests: [number, number][] = testRegions(blanked);
      for (const { from, value } of strings as { from: number; value: string }[]) {
        if (!/[가-힣]/.test(value) || tests.some(([start, end]) => start <= from && from < end)) continue;
        if (stored <= from && from < source.indexOf("\n];", stored)) continue;
        if (!allowed[path]?.includes(value)) found.push(`${path}: ${value}`);
      }
    }
    expect(found).toEqual([]);
  });
});
