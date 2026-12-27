import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { allowedLicenses, isAllowed, packageProblems } from "./check-packages.mjs";

const allowed = allowedLicenses(await readFile("../deny.toml", "utf8"));
const now = Date.parse("2026-12-27T12:00:00Z");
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
  assert.deepEqual(packageProblems(entry, registry, allowed, now), []);
});

test("another file under the name of a package is found", () => {
  const other = { resolved: "https://registry.npmjs.org/b/-/b-1.0.0.tgz", integrity: "sha512-b" };
  for (const change of [
    other,
    { integrity: other.integrity },
    { resolved: other.resolved },
    { integrity: undefined },
  ]) {
    assert.equal(packageProblems({ ...entry, ...change }, registry, allowed, now).length, 1);
  }
});

test("a new version, and one that the registry does not know, are found", () => {
  assert.equal(packageProblems(entry, registry, allowed, now - 1).length, 1);
  assert.equal(packageProblems({ ...entry, version: "2.0.0" }, registry, allowed, now).length, 3);
});
