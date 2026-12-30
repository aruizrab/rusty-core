import assert from "node:assert/strict";
import { test } from "node:test";
import { type Draft, isUnsaved, opened } from "./drafts.ts";
import { changed, textOf } from "./scenario.ts";

const names = (drafts: readonly Draft[]) => drafts.map(({ name }) => name);
const edited = ([first, ...others]: readonly Draft[], text: string): Draft[] => [
  { ...(first as Draft), history: changed((first as Draft).history, text) },
  ...others,
];

test("a new scenario does not take the place of one that somebody changed", () => {
  const work = edited(opened([], "My network", "empty"), "work");
  const two = opened(work, "My network", "empty");
  assert.deepEqual(names(two), ["My network 2", "My network"]);
  const back = opened(two, "My network", "work");
  assert.deepEqual(names(back), ["My network"], "what nobody changed does not stay");
  assert.deepEqual((back[0] as Draft).history.texts, ["empty", "work"], "it can still be undone");
});

test("a second file with the same name can be told apart, also when it is saved", () => {
  const first = edited(opened([], "bus.yaml", "a"), "b");
  assert.deepEqual(names(opened(first, "bus.yaml", "c")), ["bus 2.yaml", "bus.yaml"]);
});

test("only the last five that somebody changed stay, whatever else is opened", () => {
  let drafts: readonly Draft[] = [];
  for (let number = 1; number <= 7; number++) drafts = edited(opened(drafts, `${number}`, "empty"), `work ${number}`);
  drafts = opened(drafts, "8", "empty");
  drafts = opened(drafts, "9", "another");
  assert.deepEqual(names(drafts), ["9", "7", "6", "5", "4", "3"]);
  assert.equal(textOf((drafts[5] as Draft).history), "work 3");
});

test("it knows what is not saved, also after more changes than can be undone", () => {
  let [much] = opened([], "a", "empty") as [Draft];
  for (let number = 0; number < 120; number++) [much] = edited([much], `${number}`) as [Draft];
  assert.ok(isUnsaved({ ...much, history: { ...much.history, at: 0 } }));
  const [fresh] = opened([], "a", "empty") as [Draft];
  const [work] = edited([fresh], "work") as [Draft];
  assert.deepEqual([fresh, work, { ...work, saved: "work" }, { ...work, saved: "old" }].map(isUnsaved), [
    false,
    true,
    false,
    true,
  ]);
});
