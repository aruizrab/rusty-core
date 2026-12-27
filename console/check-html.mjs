// Fails if our code sets HTML directly. Text of a run can come from a stranger, and Preact
// shows it as text only as long as nobody goes around it.
import { readdir, readFile } from "node:fs/promises";

const forbidden =
  /innerHTML|outerHTML|insertAdjacentHTML|setHTMLUnsafe|parseHTMLUnsafe|createContextualFragment|parseFromString|srcdoc|document\.write/i;

let found = 0;
for (const file of await readdir("src", { recursive: true })) {
  if (file.startsWith("generated") || !/\.(ts|tsx|html)$/.test(file)) continue;
  const lines = (await readFile(`src/${file}`, "utf8")).split("\n");
  for (const [index, line] of lines.entries()) {
    const name = line.match(forbidden)?.[0];
    if (!name) continue;
    console.error(`src/${file}:${index + 1}: ${name} sets HTML directly. Let Preact show it as text.`);
    found += 1;
  }
}
process.exitCode = found ? 1 : 0;
