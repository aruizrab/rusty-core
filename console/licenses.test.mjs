import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { copyrightComments, licenses, packageOf } from "./licenses.mjs";

/** The licenses for a page with one package, which has these files, and code of ours. */
async function collect(files, license = "MIT") {
  const root = await mkdtemp(join(tmpdir(), "licenses-"));
  const directory = join(root, "node_modules/@some/package");
  try {
    await mkdir(directory, { recursive: true });
    await writeFile(
      join(directory, "package.json"),
      JSON.stringify({ name: "@some/package", version: "1.2.3", license }),
    );
    for (const [name, text] of Object.entries(files)) await writeFile(join(directory, name), text);
    return await licenses([join(directory, "a.js"), "src/ours.ts"], "TEXT OF APACHE");
  } finally {
    await rm(root, { recursive: true });
  }
}

test("a package is known by the last node_modules in the path", () => {
  assert.equal(packageOf("node_modules/a/node_modules/@b/c/d/e.js"), "node_modules/a/node_modules/@b/c");
  assert.equal(packageOf("src/main.tsx"), undefined);
});

test("the license and the notice of a package are taken whole", async () => {
  const text = await collect({ "a.js": "// Copyright A\n", LICENSE: "MIT of A", "NOTICE.txt": "Notice of A" });
  assert.match(text, /@some\/package 1\.2\.3: MIT\n\nMIT of A\n\nNotice of A\n$/);
});

test("without a license file, the comments and the text of Apache-2.0 have to do", async () => {
  const text = await collect(
    { "a.js": "// Copyright A\n// All of it.\ncode();\n// Copyright later\n" },
    "(Apache-2.0 AND MIT)",
  );
  assert.match(text, /\/\/ Copyright A\n\/\/ All of it\.\n\nTEXT OF APACHE\n$/);
});

test("a package without a license text is refused, whatever else it has", async () => {
  for (const files of [
    { NOTICE: "Notice of A" },
    { LICENSE: " \n" },
    { COPYRIGHT: "A" },
    { "a.js": "// Copyright A\ncode();" },
  ]) {
    await assert.rejects(collect({ "a.js": "code();", ...files }), /@some\/package 1\.2\.3 has no license text/);
  }
});

test("without a license file, a comment with the whole license is enough", async () => {
  const text = await collect({ "a.js": "// Copyright A\n// Permission is hereby granted.\ncode();" });
  assert.match(text, /\/\/ Permission is hereby granted\.\n$/);
});

test("comments of both kinds at the start count", () => {
  assert.deepEqual(copyrightComments("/* Copyright A */\n// Copyright B\n// more\n/** What it does. */\nf();"), [
    "/* Copyright A */",
    "// Copyright B\n// more",
  ]);
});
