import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { describe, it } from "node:test";
import { parse } from "yaml";
import { keepLayout } from "./layout.ts";
import { addGnb, addGroup, addPhone, addStep, connect, read, remove, rename } from "./scenario.ts";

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
  "other line ends": (text) => text.replaceAll("\n", "\r\n"),
  "spaces at the ends": (text) => text.replace(/([^\n])\n/g, "$1  \n"),
  "no end of the last line": (text) => text.trimEnd(),
};

const say = (text: string) => JSON.stringify(parse(text, { schema: "failsafe" }));

/** The lines that are gone, and how many are new. */
function changes(before: string, after: string): { gone: string[]; more: number } {
  const left = after.split("\n");
  const gone = before.split("\n").filter((line) => {
    const at = left.indexOf(line);
    if (at >= 0) left.splice(at, 1);
    return at < 0;
  });
  return { gone, more: left.length };
}

describe("the layout of a file", () => {
  for (const [layout, wear] of Object.entries(LAYOUTS)) {
    it(`stays with ${layout}`, () => {
      for (const { name, text } of EXAMPLES) {
        const { pieces } = read(text);
        const gnb = pieces.find(({ kind }) => kind === "gnbs")?.name as string;
        const phone = pieces.find(({ kind }) => kind === "phones" || kind === "groups")?.name;
        const edits: Record<string, (text: string) => string> = {
          "add a gNB": (now) => addGnb(now, { x: 1, y: 2 }).text,
          "add a phone": (now) => addPhone(now, gnb).text,
          "add a group": (now) => addGroup(now, [gnb], 3).text,
          "rename a gNB": (now) => rename(now, gnb, "other"),
          "remove a gNB": (now) => remove(now, gnb),
          ...(phone && {
            "add a step": (now) => addStep(now, phone, "register"),
            "remove a phone": (now) => remove(now, phone),
            connect: (now) => connect(now, phone, gnb),
          }),
        };
        const worn = wear(text);
        for (const [what, work] of Object.entries(edits)) {
          const [plain, now] = [work(text), work(worn)];
          assert.equal(say(now), say(plain), `${name}: ${what}`);
          if (layout === "other line ends") assert.doesNotMatch(now, /[^\r]\n/, `${name}: ${what}`);
          const [usual, here] = [changes(text, plain), changes(worn, now)];
          // Each empty line that goes with others is several here.
          const most = usual.gone.length + 2 * usual.gone.filter((line) => line === "").length + 2;
          assert.ok(
            here.gone.length <= most,
            `${name}: ${what} changes ${here.gone.length} lines:\n${here.gone.join("\n")}`,
          );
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
    const many =
      "gnbs: {\n  west: {id: 000001/24},\n  east: {id: 000002/24}\n}\nphones:\n  a: {supi: imsi-999700000000001, gnb: west}\n";
    assert.equal(connect(many, "a", "east"), many.replace("gnb: west", "gnb: east"));
  });

  it("gives up if the library changed more than spaces, or if it would take too long", () => {
    assert.equal(keepLayout("a:  'b'", 'a: "b"', 'a: "c"'), undefined);
    assert.equal(keepLayout("a:  1\nb: 1", "a: 1\nb: 1", "a: 1\nb: 2"), "a:  1\nb: 2");
    const long = Array.from({ length: 4000 }, (_, at) => `k${at}: 1`).join("\n");
    assert.equal(keepLayout(`${long} `, long, long.replace("k0: 1", "k0: 2").replace(/1$/, "2")), undefined);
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
