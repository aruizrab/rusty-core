// Runs the scenario of the page with the core that the page has, and writes the answers of the core
// for browsers that cannot start it. Usage: node record.mjs <directory of the built page>
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { runToEnd } from "../control.js";
import { openCore } from "./core.mjs";

const page = process.argv[2];
const answers = await runToEnd(await openCore(page), await readFile(join(page, "network.yaml"), "utf8"));
const parts = answers.flatMap((answer) => {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(answer.length);
  return [length, answer];
});
await writeFile(join(page, "recorded.bin"), Buffer.concat(parts));
