import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { load, open } from "./run/load.ts";
import type { Run } from "./run/run.ts";
import { causesOf } from "./run/view.ts";
import { sentence } from "./text.ts";
import { linesOf, reasonOf, repeated } from "./why.ts";

const parquet = new File([await readFile(new URL("../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});
const handover = run.radio?.handovers.find(({ isDone, reason }) => isDone && reason >= 0);
assert.ok(handover);
const { reason, end } = handover;

describe("the causes in lines", () => {
  const { rows } = causesOf(run, end);
  const none = new Set<number>();
  /** Every line in short: how many causes it is, and those that are not in sight in brackets. */
  const short = (most: number, opened: ReadonlySet<number> = none, of: Run = run) =>
    linesOf(of, end, rows, most, opened).lines.map((line) => ("more" in line ? `(${line.more})` : line.rows.length));
  const at = rows.indexOf(reason);

  test("keep in sight why a phone went to another gNB, and the first cause", () => {
    assert.ok(at > 2, "the example has something between the two");
    const { lines, next } = linesOf(run, end, rows, 1, none);
    const rest = rows.length - at - 2;
    assert.deepEqual(short(1), [1, `(${at - 1})`, 1, `(${rest})`, 1]);
    assert.deepEqual(
      lines.flatMap((line) => ("more" in line ? [] : line.rows)),
      [rows[0], reason, rows.at(-1)],
    );
    assert.equal(next, rows[1]);
    // It is among the first ones already, or comes right after them.
    assert.equal(short(at + 1).filter((line) => typeof line === "string").length, rest > 0 ? 1 : 0);
    assert.deepEqual(short(at)[at], 1);
    // A single one more is shown instead of a line that says so.
    const all = short(1000).length;
    assert.equal(linesOf(run, end, rows, all - 1, none).next, undefined);
    assert.ok(linesOf(run, end, rows, all - 2, none).next !== undefined);
    const other = { ...run, radio: undefined } as unknown as Run;
    assert.deepEqual(short(1, none, other), [1, `(${rows.length - 2})`, 1]);
  });

  test("leave nothing out without saying so", () => {
    for (let most = 1; most < rows.length + 2; most++) {
      const { lines } = linesOf(run, end, rows, most, none);
      const all = lines.reduce((sum, line) => sum + ("more" in line ? line.more : line.rows.length), 0);
      assert.equal(all, rows.length, `with ${most}`);
    }
  });

  test("show what repeats one by one only after somebody opened it", () => {
    const part = linesOf(run, end, rows, 1000, none).lines.find((line) => "rows" in line && line.rows.length > 1);
    assert.ok(part && "rows" in part);
    const opened = linesOf(run, end, rows, 1000, new Set([part.rows[0] as number]));
    assert.ok(opened.lines.every((line) => "rows" in line && line.rows.length === 1));
    // Each line says how much earlier it was than the one above it.
    const above = opened.lines.map((line) => ("rows" in line ? line.from : undefined));
    assert.deepEqual(above, [end, ...rows.slice(0, -1)]);
  });
});

test("what repeats is said in words", () => {
  const { rows } = causesOf(run, reason);
  const [part] = linesOf(run, reason, rows, 1000, new Set()).lines;
  assert.ok(part && "rows" in part && part.rows.length > 1);
  const phone = run.nodes[handover.phone];
  assert.match(
    repeated(run, part),
    new RegExp(`^The timer Measurement of ${phone} ran out \\d+ times in [\\d.]+ m?s$`),
  );
  const sent = run.kind.findIndex((_, row) => sentence(run, row).startsWith("smf sends"));
  const two = [sent, reason];
  const apart = { ...run, time: run.time.map((_, row) => (row === sent ? 9e9 : 0)) } as Run;
  const text = sentence(run, sent);
  assert.equal(
    repeated(apart, { rows: [...two, ...two, ...two], every: 2 }),
    `${text}, and what led to it, 3 times in 9 s`,
  );
  assert.equal(repeated(apart, { rows: [sent, sent, reason], every: 1 }), `${text} 3 times in 9 s`);
});

test("the timers of two nodes, or two timers of one, are not one that ran out", () => {
  const timer = causesOf(run, reason).rows[0] as number;
  for (const column of ["node", "name"] as const) {
    const [one, other] = [run[column][timer] as number, 0];
    assert.notEqual(one, other);
    // The second one is a timer that differs only in this.
    const copy = (key: "kind" | "node" | "name") =>
      run[key].map((value, row) => (row === reason ? (run[key][timer] as number) : value));
    const same = { kind: copy("kind"), node: copy("node"), name: copy("name") };
    const mixed = { ...run, ...same, [column]: run[column].map((value, row) => (row === reason ? other : value)) };
    const text = repeated(mixed as Run, { rows: [timer, reason, timer, reason, timer, reason], every: 2 });
    assert.match(text, /, and what led to it, 3 times/);
  }
});

test("why a phone asked for another gNB says when each strength was measured", () => {
  const { phone, from, to } = handover;
  const [old, next] = [run.nodes[from], run.nodes[to]];
  const words = reasonOf(run, reason);
  assert.match(
    words ?? "",
    new RegExp(
      `^It heard ${next} clearly better than ${old}, which it heard with −[\\d.]+ dBm\\. At its first measurement there, \\d+ m?s later, it heard ${next} with −[\\d.]+ dBm\\.$`,
    ),
  );
  const { radio } = run;
  assert.ok(radio);
  const failed = { ...run, radio: { ...radio, handovers: [{ ...handover, isDone: false }] } };
  assert.equal(reasonOf(failed, reason), words?.replace(/ At its first.*/, ""));
  const measured = { ...radio.measured, node: radio.measured.node.map((node) => (node === phone ? -1 : node)) };
  assert.equal(
    reasonOf({ ...run, radio: { ...radio, measured } }, reason),
    `It heard ${next} clearly better than ${old}.`,
  );
  assert.equal(reasonOf(run, reason + 1), undefined);
});
