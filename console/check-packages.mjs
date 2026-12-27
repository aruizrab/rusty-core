// Checks every package in the lock file, also those that only build the console: it comes from
// the registry of npm with a checksum, is at least seven days old, and has a license that
// deny.toml allows for our crates. cargo-deny does not see npm.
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

// Understands "A OR B" and "A AND B", but not both in one license.
function isAllowed(license) {
  const words = license.replace(/^\((.*)\)$/, "$1");
  if (words.includes(" OR ")) return words.split(" OR ").some((one) => allowed.has(one));
  return words.split(" AND ").every((one) => allowed.has(one));
}

async function problems([path, entry]) {
  const name = entry.name ?? path.replace(/^.*node_modules\//, "");
  const found = [];
  if (!entry.resolved?.startsWith(registry) || !entry.integrity) found.push("is not from the registry with a checksum");

  const answer = await fetch(registry + name.replace("/", "%2f"));
  if (!answer.ok) return [`${name}: the registry answered ${answer.status}`];
  const { time, versions } = await answer.json();
  const license = versions[entry.version]?.license;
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
