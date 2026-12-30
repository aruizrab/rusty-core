// Collects the licenses of the packages from npm whose code is in the page, because whoever serves
// the page passes that code on. deny.toml decides which licenses are allowed.
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";

const isLicense = /^(un)?licen[sc]e|^copying/i;
const isOther = /licen[sc]e|^copyright|notice|third.*party/i;
const isCode = /\.([cm]?[jt]sx?|json|map)$/i;

/** The directory of the package that a file is in, or nothing for code of ours. */
export function packageOf(file) {
  return file.match(/^(.*node_modules\/(?:@[^/]+\/)?[^/]+)\//)?.[1];
}

/** The comments at the start of a file that name who has the copyright. */
export function copyrightComments(code) {
  const start = code.match(/^(?:\s*(?:\/\/.*(?:\n|$)|\/\*[\s\S]*?\*\/))*/)[0];
  const blocks = start.match(/(?:[ \t]*\/\/.*(?:\n|$))+|\/\*[\s\S]*?\*\//g) ?? [];
  return blocks.map((block) => block.trim()).filter((block) => /copyright/i.test(block));
}

/** What has to come with a page that esbuild made of these files, given the text of Apache-2.0. */
export async function licenses(files, apache) {
  const packages = new Map();
  for (const file of files) {
    const directory = packageOf(file);
    if (directory) packages.set(directory, [...(packages.get(directory) ?? []), file]);
  }
  const parts = ["The packages below are in this page. Each has its license after its name.\n"];
  for (const [directory, used] of [...packages].sort(([a], [b]) => (a < b ? -1 : 1))) {
    const { name, version, license } = JSON.parse(await readFile(join(directory, "package.json"), "utf8"));
    const names = (await readdir(directory)).sort();
    const found = [];
    let isLicensed = false;
    for (const file of names.filter((one) => (isLicense.test(one) || isOther.test(one)) && !isCode.test(one))) {
      const text = await readFile(join(directory, file), "utf8");
      if (!text.trim()) continue;
      found.push(text);
      isLicensed ||= isLicense.test(file);
    }
    if (!isLicensed) {
      // Some packages have their licenses only in the comments of the code, which are not in the page,
      // and name Apache-2.0 without its text.
      const code = await Promise.all(used.map((file) => readFile(file, "utf8")));
      const comments = [...new Set(code.flatMap(copyrightComments))];
      const isApache = /Apache-2\.0/.test(license);
      // A line that only names who has the copyright is no license.
      if (!comments.length || !(isApache || comments.some((comment) => /permission|permitted/i.test(comment)))) {
        throw new Error(`${name} ${version} has no license text`);
      }
      found.push(...comments);
      if (isApache) found.push(apache);
    }
    parts.push(`${"=".repeat(80)}\n${name} ${version}: ${license}\n`, ...found.map((text) => `${text.trimEnd()}\n`));
  }
  return parts.join("\n");
}
