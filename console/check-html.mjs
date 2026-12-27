// Fails if code of ours that gets into the page sets HTML directly, wherever the file is. Text of
// a run can come from a stranger, and Preact shows it as text only as long as nobody goes around it.
// It is there against mistakes. Who wants to hide a name from it can, so reviewers look too.
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { page } from "./page.mjs";

const forbidden =
  /innerHTML|outerHTML|insertAdjacentHTML|insertHTML|setHTMLUnsafe|parseHTMLUnsafe|createContextualFragment|parseFromString|srcdoc|document\.write/i;

/** Lines of the page that set HTML directly, without those of packages. */
export async function htmlProblems(options) {
  // Looks at what esbuild makes, which has no comments and no escaped names any more.
  const { outputFiles } = await build({ ...options, packages: "external", write: false });
  const problems = [];
  for (const output of outputFiles) {
    let file = output.path;
    for (const line of output.text.split("\n")) {
      // esbuild names the file above the code that came from it.
      file = line.match(/^\/\/ (.+\.\w+)$/)?.[1] ?? file;
      const name = line.match(forbidden)?.[0];
      if (name) problems.push(`${file}: ${name} sets HTML directly. Let Preact show it as text.`);
    }
  }
  return problems;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const problems = await htmlProblems(page);
  for (const problem of problems) console.error(problem);
  process.exitCode = problems.length ? 1 : 0;
}
