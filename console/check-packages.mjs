// Checks every package in the lock file, also those that only build the console: the file that
// npm installs is the one that the registry has for this name and version, it is at least seven
// days old, and has a license that deny.toml allows for our crates. cargo-deny does not see npm.
// This is against hostile packages. A hostile change of this repository could remove the check
// itself, so that is for the review.
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const days = 7;

// Newer versions that close a security hole, as "name@version". Remove them after a week.
const urgent = new Set([]);

/** The licenses on the list in deny.toml. */
export function allowedLicenses(deny) {
  const list = deny.match(/^allow = \[(.*?)^\]/ms)[1];
  return new Set([...list.matchAll(/^\s*"(.+)",?$/gm)].map((match) => match[1]));
}

/** Understands "A OR B" and "A AND B". Anything with both, or with more parentheses, is refused. */
export function isAllowed(license, allowed) {
  if (typeof license !== "string") return false;
  const words = license.replace(/^\(([^()]*)\)$/, "$1");
  if (/[()]/.test(words) || (words.includes(" OR ") && words.includes(" AND "))) return false;
  if (words.includes(" OR ")) return words.split(" OR ").some((one) => allowed.has(one));
  return words.split(" AND ").every((one) => allowed.has(one));
}

/** Files that npm would install from instead of the one that this checks. */
export function otherLockFiles(files) {
  return files.filter((file) => file === "npm-shrinkwrap.json");
}

/** The name under which our code finds the package at a path of the lock file. */
export function nameOf(path) {
  return path.replace(/^.*node_modules\//, "");
}

/** What is wrong with an entry of the lock file, given what the registry says about its package. */
export function packageProblems(path, entry, { time, versions }, allowed, now) {
  const { dist, license } = versions[entry.version] ?? {};
  const problems = [];
  // npm writes a name only if it installs another package under this one.
  if (entry.name !== undefined && entry.name !== nameOf(path)) problems.push(`is really ${entry.name}`);
  if (!entry.integrity || entry.integrity !== dist?.integrity || entry.resolved !== dist.tarball) {
    problems.push("is not the file that the registry has for it");
  }
  if (!isAllowed(license, allowed)) problems.push(`has the license ${JSON.stringify(license)}`);
  const age = (now - Date.parse(time[entry.version])) / 86_400_000;
  if (!(age >= days)) problems.push(`is only ${age.toFixed(1)} days old`);
  return problems;
}

async function check(path, entry, allowed) {
  const name = nameOf(path);
  const answer = await fetch(`https://registry.npmjs.org/${encodeURIComponent(name)}`).catch((error) => error);
  if (!answer.ok) return [`${name}: no answer from the registry (${answer.status ?? answer.cause ?? answer})`];
  const id = `${name}@${entry.version}`;
  const now = urgent.has(id) ? Number.POSITIVE_INFINITY : Date.now();
  return packageProblems(path, entry, await answer.json(), allowed, now).map((problem) => `${id} ${problem}`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const allowed = allowedLicenses(await readFile("../deny.toml", "utf8"));
  const { packages } = JSON.parse(await readFile("package-lock.json", "utf8"));
  const entries = Object.entries(packages).filter(([path]) => path !== "");
  const problems = (await Promise.all(entries.map(([path, entry]) => check(path, entry, allowed)))).flat();
  for (const file of otherLockFiles(await readdir("."))) problems.push(`npm uses ${file} instead of package-lock.json`);
  for (const problem of problems) console.error(problem);
  console.log(`${entries.length} packages, ${problems.length} problems`);
  process.exitCode = problems.length || !entries.length ? 1 : 0;
}
