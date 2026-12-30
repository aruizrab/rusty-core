import assert from "node:assert/strict";
import { test } from "node:test";
import { datasetsIn } from "./files.ts";

const found = (path: string) => ({ path, file: new File([], path.split("/").at(-1) as string) });

test("finds each run in a directory of runs, in order", () => {
  const datasets = datasetsIn(
    [
      "runs/r10/events.parquet",
      "runs/r2/events.jsonl",
      "runs/r2/manifest.json",
      "runs/r2/events.parquet",
      "runs/notes.txt",
    ].map(found),
  );
  assert.deepEqual(
    datasets.map(({ name, ...files }) => [name, Object.keys(files)]),
    [
      ["runs/r2", ["parquet", "jsonl", "manifest"]],
      ["runs/r10", ["parquet"]],
    ],
  );
});

test("takes a single file with another name", () => {
  const [dataset] = datasetsIn([found("events (1).parquet")]);
  assert.equal(dataset?.name, "events (1).parquet");
  assert.ok(dataset?.parquet);
  assert.deepEqual(datasetsIn([found("a.jsonl"), found("b.jsonl")]), []);
  assert.deepEqual(datasetsIn([found("manifest.json")]), []);
});

test("does not take the table of phones for that of events", () => {
  const [dataset] = datasetsIn(["runs/a/events (1).parquet", "runs/a/phones.parquet"].map(found));
  assert.equal(dataset?.parquet?.name, "events (1).parquet");
  assert.deepEqual(datasetsIn([found("phones.parquet")]), []);
});
