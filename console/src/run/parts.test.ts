import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { load, open } from "./load.ts";
import { partOf, partsIn } from "./parts.ts";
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
  // The example has no slices, no policies and no register of devices.
  assert.equal(partOf(made(["nssf", "function"]), 0)?.name, "Network Slice Selection Function");
  assert.equal(partOf(made(["pcf", "function"]), 0)?.name, "Policy Control Function");
  assert.equal(partOf(made(["eir", "function"]), 0)?.name, "5G-Equipment Identity Register");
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

test("a function that nobody knows has no explanation, whatever its name is", () => {
  assert.equal(partOf(made(["constructor", "function"]), 0), undefined);
  assert.deepEqual(partsIn(made(["constructor", "function"])), []);
});
