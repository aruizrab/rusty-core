// Fails if code of ours that gets into the page sets HTML directly, wherever the file is. Text of
// a run can come from a stranger, and Preact shows it as text only as long as nobody goes around it.
import { readFile } from "node:fs/promises";
import { build } from "esbuild";
import { page } from "./page.mjs";

const forbidden =
  /innerHTML|outerHTML|insertAdjacentHTML|setHTMLUnsafe|parseHTMLUnsafe|createContextualFragment|parseFromString|srcdoc|document\.write/i;

const { metafile } = await build({ ...page, write: false, metafile: true });
const files = Object.keys(metafile.inputs).filter((file) => !file.startsWith("node_modules/"));

let found = 0;
for (const file of files) {
  const lines = (await readFile(file, "utf8")).split("\n");
  for (const [index, line] of lines.entries()) {
    const name = line.match(forbidden)?.[0];
    if (!name) continue;
    console.error(`${file}:${index + 1}: ${name} sets HTML directly. Let Preact show it as text.`);
    found += 1;
  }
}
console.log(`${files.length} files of the page, ${found} set HTML directly`);
process.exitCode = found ? 1 : 0;
