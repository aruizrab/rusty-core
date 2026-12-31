import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { parse } from "yaml";
import { dressed, keepLayout, undressed } from "./layout.ts";
import { addGnb, addGroup, addPhone, addStep, addUpf, connect, read, remove, rename } from "./scenario.ts";

const SCENARIOS = new URL("../../../scenarios/", import.meta.url);
const EXAMPLES = readdirSync(SCENARIOS)
  .filter((one) => one.endsWith(".yaml"))
  .map((name) => ({ name, text: readFileSync(new URL(name, SCENARIOS), "utf8") }));

/** How other people and tools write the same file. */
const LAYOUTS: Record<string, (text: string) => string> = {
  "four spaces": (text) => text.replace(/^ +/gm, (all) => all + all),
  "spaces in braces": (text) =>
    text.replace(/^[^#\n]*/gm, (code) => code.replace(/\{(?=\S)(?!\})/g, "{ ").replace(/(?<=[^{ ])\}/g, " }")),
  "aligned comments": (text) => text.replace(/(\S) # /g, "$1      # "),
  "many empty lines": (text) => text.replace(/\n\n/g, "\n\n\n\n"),
  "spaces at the ends": (text) => text.replace(/([^\n])\n/g, "$1  \n"),
  "commas at the ends": (text) => text.replace(/^[^#\n]*/gm, (code) => code.replace(/(?<=[^{[ ])(?=[}\]])/g, ",")),
  "escapes that nobody needs": (text) => text.replace(/"0(?=\d+")/g, '"\\x30'),
  "keys with a question mark": (text) => text.replace(/^(gnbs|groups|timeline):\n/gm, "? $1\n:\n"),
  "no end of the last line": (text) => text.trimEnd(),
};

const say = (text: string) => JSON.stringify(parse(text, { schema: "failsafe" }));

/** The lines that are gone. */
function changes(before: string, after: string): string[] {
  const left = after.split("\n");
  return before.split("\n").filter((line) => {
    const at = left.indexOf(line);
    if (at >= 0) left.splice(at, 1);
    return at < 0;
  });
}

function editsOf(text: string): Record<string, (text: string) => string> {
  const { pieces } = read(text);
  const gnb = pieces.find(({ kind }) => kind === "gnbs")?.name as string;
  const phone = pieces.find(({ kind }) => kind === "phones" || kind === "groups")?.name;
  return {
    "add a gNB": (now) => addGnb(now, { x: 1, y: 2 }).text,
    "add a phone": (now) => addPhone(now, gnb).text,
    "add a group": (now) => addGroup(now, [gnb], 3).text,
    "add a UPF": (now) => addUpf(now).text,
    "rename a gNB": (now) => rename(now, gnb, "other"),
    "remove a gNB": (now) => remove(now, gnb),
    ...(phone && {
      "add a step": (now) => addStep(now, phone, "register"),
      "remove a phone": (now) => remove(now, phone),
      connect: (now) => connect(now, phone, gnb),
    }),
  };
}

describe("the layout of a file", () => {
  for (const [number, [layout, wear]] of Object.entries(LAYOUTS).entries()) {
    it(`stays with ${layout}, alone and with each of the next ones`, () => {
      for (const [example, { name, text }] of EXAMPLES.entries()) {
        const edits = editsOf(text);
        const plain = Object.values(edits).map((work) => work(text));
        for (const [other, change] of Object.entries(LAYOUTS).slice(number)) {
          // All pairs with all files take a minute.
          if (layout !== other && example % 6 !== 0) continue;
          const worn = layout === other ? wear(text) : change(wear(text));
          assert.equal(say(worn), say(text), `${name} with ${other} is the same scenario`);
          for (const [at, [what, work]] of Object.entries(edits).entries()) {
            const now = work(worn);
            const about = `${name} with ${other}: ${what}`;
            assert.equal(say(now), say(plain[at] as string), about);
            const [usual, here] = [changes(text, plain[at] as string), changes(worn, now)];
            // Each empty line that goes with others is several here.
            const most = usual.length + 2 * usual.filter((line) => line === "").length + 3;
            assert.ok(here.length <= most, `${about} changes ${here.length} lines:\n${here.join("\n")}`);
          }
        }
      }
    });
  }

  it("fits what is new to the rest", () => {
    const wide =
      'gnbs:\n    west: { id: 000001/24 }   # the first\n\n\n    east: { id: 000002/24 }\nphones:\n    a:\n        supi: imsi-999700000000001\n        gnb:  west  # near\nnetwork:\n    plmn: 999-70\n    slices:\n    - "1"\n';
    assert.equal(connect(wide, "a", "east"), wide.replace("gnb:  west  #", "gnb: east #"));
    const more = addPhone(wide, "west").text;
    assert.ok(
      more.includes(
        "  gnb:  west  # near\n    phone-1:\n        supi: imsi-999700000000002\n        gnb: west\nnetwork:",
      ),
      more,
    );
    assert.ok(more.startsWith(wide.slice(0, wide.indexOf("network:"))));
    assert.match(more, /slices:\n {4}- "1"\n\ntimeline:\n {4}phone-1-registers: \{ at: 0s/);
    const single = wide.replace(/a:\n {8}supi: (.*)\n {8}gnb: {2}west/, "a: {supi: $1, gnb: west}");
    assert.match(remove(single, "a"), /\nphones: {}\nnetwork:/, "and nothing stays on a line of its own");
    const json =
      '{\n  "network": {"plmn": "999-70"},\n  "gnbs": {\n    "a": {"id": "000001/24"},\n    "b": {"id": "000002/24"}\n  },\n  "phones": {\n    "p": {"supi": "imsi-999700000000001", "gnb": "a"}\n  }\n}\n';
    assert.equal(connect(json, "p", "b"), json.replace('"gnb": "a"', '"gnb": "b"'));
    const ends = json.replace('"000002/24"}\n', '"000002/24"},\n');
    const { text: longer } = addGnb(ends);
    assert.ok(
      longer.includes('    "b": {"id": "000002/24"}, gnb-1: {id: 000003/24, tracking_area: "000001"},\n  },\n'),
      longer,
    );
    const lines = "gnbs:\n  {\n    a: { id: 000001/24 },\n  }\nphones:\n  p: { supi: imsi-999700000000001, gnb: a }\n";
    assert.equal(remove(lines, "p"), lines.replace(/phones:.*/s, "phones: {}\n"));
    const many =
      "gnbs: {\n  west: {id: 000001/24},\n  east: {id: 000002/24}\n}\nphones:\n  a: {supi: imsi-999700000000001, gnb: west}\n";
    assert.equal(connect(many, "a", "east"), many.replace("gnb: west", "gnb: east"));
  });

  it("puts line ends and the byte order mark back", () => {
    for (const file of ["a\nb\n", "a\r\nb\r\n", "\uFEFFa\r\nb", "\uFEFFa\n", "a"]) {
      const { text, dress } = undressed(file);
      assert.doesNotMatch(text, /[\r\uFEFF]/);
      assert.equal(dressed(text, dress), file);
    }
    const { text, dress } = undressed("a\r\nb\rc\r\nd\n\r\n");
    assert.equal(text, "a\nb\nc\nd\n\n");
    assert.equal(dressed(text, dress), "a\r\nb\r\nc\r\nd\r\n\r\n", "one that mixes them gets what is there most");
  });

  it("gives up if the library changed too much, or if it would take too long", () => {
    assert.equal(keepLayout(`a:  ${"b".repeat(99)}\nc: 1`, "a: d\nc: 1", "a: d\nc: 2", true), undefined);
    assert.equal(keepLayout("a:  1\nb: 1", "a: 1\nb: 1", "a: 1\nb: 2", true), "a:  1\nb: 2");
    const long = Array.from({ length: 4000 }, (_, at) => `k${at}: 1`).join("\n");
    assert.equal(keepLayout(`${long} `, long, long.replace("k0: 1", "k0: 2").replace(/1$/, "2"), true), undefined);
  });

  it("writes all anew if the lines would mean something else", () => {
    // Every map has an indentation of its own.
    const text =
      "phones:\n      a:\n         supi: imsi-999700000000001\n         gnb: west\ngnbs:\n west: {}\nnetwork:\n    plmn: 999-70\n";
    const { text: more, name } = addGnb(text);
    assert.deepEqual(
      read(more)
        .pieces.filter(({ kind }) => kind === "gnbs")
        .map((one) => one.name),
      ["west", name],
    );
    assert.equal(read(more).pieces.find((one) => one.name === "a")?.gnbs[0], "west");
  });
});
