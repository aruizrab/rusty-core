// Checks every package in the lock file, also those that only build the console: the file that
// npm installs is the one that the registry has for this name and version, it is at least seven
// days old, and has a license that deny.toml allows for our crates. cargo-deny does not see npm.
import { readFile } from "node:fs/promises";

const registry = "https://registry.npmjs.org/";
const days = 7;

// Newer versions that close a security hole, as "name@version". Remove them after a week.
const urgent = new Set([]);

const allowed = new Set(
  (await readFile("../deny.toml", "utf8"))
    .match(/^allow = \[(.*?)^\]/ms)[1]
    .matchAll(/^\s*"(.+)",?$/gm)
    .map((match) => match[1]),
);

// Understands "A OR B" and "A AND B". Anything with both, or with more parentheses, is refused.
function isAllowed(license) {
  const words = license.replace(/^\(([^()]*)\)$/, "$1");
  if (/[()]/.test(words) || (words.includes(" OR ") && words.includes(" AND "))) return false;
  if (words.includes(" OR ")) return words.split(" OR ").some((one) => allowed.has(one));
  return words.split(" AND ").every((one) => allowed.has(one));
}

async function problems([path, entry]) {
  const name = entry.name ?? path.replace(/^.*node_modules\//, "");
  const found = [];
  const answer = await fetch(registry + name.replace("/", "%2f")).catch((error) => error);
  if (!answer.ok) return [`${name}: no answer from the registry (${answer.status ?? answer.cause ?? answer})`];
  const { time, versions } = await answer.json();
  const { dist, license } = versions[entry.version] ?? {};
  if (!entry.integrity || entry.integrity !== dist?.integrity || entry.resolved !== dist.tarball) {
    found.push("is not the file that the registry has for it");
  }
  if (typeof license !== "string" || !isAllowed(license)) found.push(`has the license ${JSON.stringify(license)}`);
  const age = (Date.now() - Date.parse(time[entry.version])) / 86_400_000;
  if (!(age >= days) && !urgent.has(`${name}@${entry.version}`)) found.push(`is only ${age.toFixed(1)} days old`);
  return found.map((problem) => `${name}@${entry.version} ${problem}`);
}

const { packages } = JSON.parse(await readFile("package-lock.json", "utf8"));
const entries = Object.entries(packages).filter(([path]) => path !== "");
const found = (await Promise.all(entries.map(problems))).flat();
for (const problem of found) console.error(problem);
console.log(`${entries.length} packages, ${found.length} problems`);
process.exitCode = found.length || !entries.length ? 1 : 0;
