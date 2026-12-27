import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { allowedLicenses, isAllowed, nameOf, otherLockFiles, packageProblems } from "./check-packages.mjs";

const allowed = allowedLicenses(await readFile("../deny.toml", "utf8"));
const now = Date.parse("2026-12-27T12:00:00Z");
const path = "node_modules/b/node_modules/a";
const entry = { version: "1.0.0", resolved: "https://registry.npmjs.org/a/-/a-1.0.0.tgz", integrity: "sha512-a" };
const registry = {
  time: { "1.0.0": "2026-12-20T12:00:00Z" },
  versions: { "1.0.0": { license: "MIT", dist: { tarball: entry.resolved, integrity: entry.integrity } } },
};

test("licenses are those of deny.toml", () => {
  for (const license of ["MIT", "(MIT)", "(Apache-2.0 AND BSD-3-Clause)", "GPL-3.0 OR MIT"]) {
    assert.ok(isAllowed(license, allowed), license);
  }
  const refused = [
    "MPL-2.0",
    "NCSA",
    "MIT AND GPL-3.0",
    "(MIT OR Apache-2.0) AND (GPL-3.0 OR AGPL-3.0)",
    "",
    undefined,
  ];
  for (const license of refused) assert.ok(!isAllowed(license, allowed), String(license));
});

test("a package that is a week old and from the registry is fine", () => {
  assert.deepEqual(packageProblems(path, entry, registry, allowed, now), []);
});

test("another file under the name of a package is found", () => {
  const other = { resolved: "https://registry.npmjs.org/b/-/b-1.0.0.tgz", integrity: "sha512-b" };
  for (const change of [
    other,
    { integrity: other.integrity },
    { resolved: other.resolved },
    { integrity: undefined },
  ]) {
    assert.equal(packageProblems(path, { ...entry, ...change }, registry, allowed, now).length, 1);
  }
});

test("a file without a checksum is found, even if the registry has none", () => {
  const versions = { "1.0.0": { license: "MIT", dist: { tarball: entry.resolved } } };
  const { integrity, ...bare } = entry;
  assert.equal(packageProblems(path, bare, { ...registry, versions }, allowed, now).length, 1);
});

test("another package under the name of one is found", () => {
  assert.equal(nameOf("node_modules/b/node_modules/@c/a"), "@c/a");
  assert.deepEqual(packageProblems(path, { ...entry, name: "a" }, registry, allowed, now), []);
  assert.deepEqual(packageProblems(path, { ...entry, name: "chalk" }, registry, allowed, now), ["is really chalk"]);
});

test("a file that npm prefers to the lock file is found", () => {
  assert.deepEqual(otherLockFiles(["package-lock.json", "npm-shrinkwrap.json"]), ["npm-shrinkwrap.json"]);
});

test("a new version, and one that the registry does not know, are found", () => {
  assert.equal(packageProblems(path, entry, registry, allowed, now - 1).length, 1);
  assert.equal(packageProblems(path, { ...entry, version: "2.0.0" }, registry, allowed, now).length, 3);
});
