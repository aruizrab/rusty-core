import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { htmlProblems } from "./check-html.mjs";
import { page } from "./page.mjs";

async function check(files) {
  const directory = await mkdtemp(join(tmpdir(), "check-html-"));
  try {
    for (const [name, text] of Object.entries(files)) await writeFile(join(directory, name), text);
    const entryPoints = [join(directory, Object.keys(files)[0])];
    return await htmlProblems({ ...page, entryPoints, logLevel: "silent" });
  } finally {
    await rm(directory, { recursive: true });
  }
}

test("text is fine, also if a comment speaks of HTML", async () => {
  assert.deepEqual(await check({ "a.ts": "// innerHTML\ndocument.body.textContent = 'a';" }), []);
});

test("a file is found in any language that gets into the page", async () => {
  for (const name of ["b.js", "b.jsx", "b.mjs", "b.mts", "b.tsx"]) {
    const problems = await check({ "a.ts": `import "./${name}";`, [name]: "document.body.innerHTML = 'a';" });
    assert.equal(problems.length, 1, name);
    assert.match(problems[0], new RegExp(`${name}: innerHTML`));
  }
  assert.equal((await check({ "a.html": '<iframe srcdoc="a"></iframe>' })).length, 1);
});

test("other ways and spellings are found", async () => {
  for (const code of [
    "document.body.inner\\u0048TML = 'a'",
    "document.body['inner' + 'HTML'] = 'a'",
    "document.execCommand('insertHTML', false, 'a')",
    "document.body.insertAdjacentHTML('beforeend', 'a')",
    "document.body.outerHTML = 'a'",
    "new DOMParser().parseFromString('a', 'text/html')",
    "document.write('a')",
    "document.body.setHTMLUnsafe('a')",
    "Document.parseHTMLUnsafe('a')",
    "document.createRange().createContextualFragment('a')",
    "h('p', { dangerouslySetInnerHTML: { __html: 'a' } })",
  ]) {
    assert.equal((await check({ "a.ts": code })).length, 1, code);
  }
});
