import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { load, open } from "./load.ts";
import { partOf, partOfAll, partsIn } from "./parts.ts";
import type { Role, Run } from "./run.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});

/** Only what decides about names. */
const made = (...nodes: [name: string, role: Role, part?: string][]) =>
  ({
    nodes: nodes.map(([name]) => name),
    roles: nodes.map(([, role]) => role),
    parts: nodes.map(([name, , part]) => part ?? name),
  }) as unknown as Run;

test("every node of a real run says what it is", () => {
  for (const node of run.nodes.keys()) assert.ok(partOf(run, node), run.nodes[node]);
  const names = Object.fromEntries(partsIn(run).map(({ names, part }) => [names, part.name]));
  assert.equal(names.amf, "Access and Mobility Management Function");
  assert.equal(names.ausf, "Authentication Server Function");
  assert.equal(names.udm, "Unified Data Management");
  assert.equal(names.smf, "Session Management Function");
  assert.equal(names.upf, "User Plane Function");
  assert.equal(names.phone, "Phone");
  assert.equal(names.gNB, "Base station of 5G");
  // The example has no slices, no policies, no register of devices and no limits of slices.
  assert.equal(partOf(made(["nssf", "function"]), 0)?.name, "Network Slice Selection Function");
  assert.equal(partOf(made(["pcf", "function"]), 0)?.name, "Policy Control Function");
  assert.equal(partOf(made(["eir", "function"]), 0)?.name, "5G-Equipment Identity Register");
  assert.equal(partOf(made(["nsacf", "function"]), 0)?.name, "Network Slice Admission Control Function");
});

test("parts are listed once, from the phones to the core", () => {
  const parts = partsIn(
    made(
      ["timeline", "timeline"],
      ["west", "function", "upf"],
      ["amf", "function"],
      ["mast", "gnb"],
      ["east", "function", "upf"],
      ["a", "phone"],
      ["b", "phone"],
    ),
  );
  assert.deepEqual(
    parts.map(({ names }) => names),
    ["phone", "gNB", "west, east", "amf", "timeline"],
  );
});

test("many of a kind do not fill the page", () => {
  const upfs = ["u1", "u2", "u3", "u4"].map((name): [string, Role, string] => [name, "function", "upf"]);
  assert.equal(partsIn(made(...upfs.slice(0, 3)))[0]?.names, "u1, u2, u3");
  assert.equal(partsIn(made(...upfs))[0]?.names, "u1, u2 and 2 more");
});

test("a mark for many functions is not explained as the first of them", () => {
  const all = made(
    ["amf", "function"],
    ["smf", "function"],
    ["a", "phone"],
    ["b", "phone"],
    ["x", "gnb"],
    ["y", "gnb"],
  );
  assert.equal(partOfAll(all, [0])?.name, "Access and Mobility Management Function");
  assert.equal(partOfAll(all, [0, 1])?.name, "Functions and servers");
  assert.equal(partOfAll(all, [2, 3])?.name, "Phone");
  assert.equal(partOfAll(all, [4, 5])?.name, "Base station of 5G");
  assert.equal(partOfAll(all, []), undefined);
});

test("a recording with very many parts does not stop the page", () => {
  const names = Array.from({ length: 200_000 }, (_, at) => `u${at}`);
  const many = { nodes: names, roles: names.map(() => "function"), parts: names.map(() => "upf") } as unknown as Run;
  const start = performance.now();
  assert.equal(partsIn(many)[0]?.names, "u0, u1 and 199,998 more");
  // It took half a minute with a search through all names for each.
  assert.ok(performance.now() - start < 5000);
});

test("a function that nobody knows has no explanation, whatever its name is", () => {
  assert.equal(partOf(made(["constructor", "function"]), 0), undefined);
  assert.deepEqual(partsIn(made(["constructor", "function"])), []);
});
