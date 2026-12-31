#!/usr/bin/env bash
# Check the skill for AI agents that this commit makes: its format, its links, that its examples
# work with the program, and that it has every command, call, option and field of the program. Then check that skills/rusty-core is as a release made it.
# Needs Python with duckdb.
# Usage: scripts/check-skill.sh
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "error: $1" >&2; exit 1; }
cargo build --quiet --locked --package rusty-core
core=${CARGO_TARGET_DIR:-$PWD/target}/debug/rusty-core
scripts/build-skill.sh "$work/rusty-core"
scripts/build-skill.sh --release "$work/release"

# What https://agentskills.io/specification asks for, the links, and the examples.
python3 - "$work" "$core" <<'PYTHON'
import os, re, subprocess, sys
from pathlib import Path
import duckdb

work, core = Path(sys.argv[1]), sys.argv[2]
skill = work / "rusty-core"
text = (skill / "SKILL.md").read_text()
problems = []

front = re.match(r"---\n(.*?)\n---\n", text, re.S)[1]
description = " ".join(re.search(r"^description: >-\n((?:  .*\n)+)", front + "\n", re.M)[1].split())
if not re.search(r"^name: rusty-core$", front, re.M):
    problems.append("the name is not that of the directory")
if len(description) > 1024:
    problems.append(f"the description has {len(description)} characters, and 1024 are allowed")
if len(text.splitlines()) >= 500:
    problems.append("SKILL.md has 500 lines or more")
for built in (text, (work / "release" / "SKILL.md").read_text()):
    for left in re.findall(r"\{(?:version|release|if \w+|end)\}", built):
        problems.append(f"SKILL.md still has {left}")

# Paths in SKILL.md. In the table, they start in references/.
paths = set(re.findall(r"references/[\w./-]*\w/?", text))
table = text.split("## Where to look", 1)[1].split("\n## ", 1)[0]
paths |= {"references/" + path for row in re.findall(r"^\|.*\|(.*)\|$", table, re.M)[1:] for path in re.findall(r"`([^`]+)`", row)}
paths.discard("references/docs")  # From the pattern of the example with grep.
for path in sorted(paths):
    if not (skill / path).exists():
        problems.append(f"SKILL.md names {path}, which does not exist")
if len(paths) < 15:
    problems.append("SKILL.md names hardly any reference, so this check may not find them")

def anchors(page, known={}):
    """The names that GitHub gives to the headings of a page, and those that it sets itself."""
    if page not in known:
        content = page.read_text()
        names = re.findall(r'<a id="([^"]+)"', content)
        for heading in re.findall(r"^#+ (.*)$", re.sub(r"^```.*?^```", "", content, flags=re.S | re.M), re.M):
            heading = re.sub(r"\[([^]]*)\]\([^)]*\)", r"\1", heading)
            name = re.sub(r"[^\w\- ]", "", heading.strip().lower()).replace(" ", "-")
            names.append(name if name not in names else f"{name}-{names.count(name)}")
        known[page] = names
    return known[page]

for page in sorted((skill / "references").rglob("*.md")):
    for groups in re.findall(r"\]\(([^)\s]+)|src=\"([^\"]+)\"|^\[[^]]+\]: *(\S+)", page.read_text(), re.M):
        link = "".join(groups)
        if re.match(r"https?:|mailto:", link):
            continue
        path, _, anchor = link.partition("#")
        target = page.parent / path if path else page
        if not target.exists() or anchor and target.suffix == ".md" and anchor not in anchors(target):
            problems.append(f"{page.relative_to(skill)} links to {link}, which does not exist")

def blocks(language):
    return re.findall(rf"```{language}\n(.*?)```", text, re.S)

(scenario,), (queries,) = blocks("yaml"), blocks("sql")
(work / "my.yaml").write_text(scenario)
environment = {**os.environ, "PATH": f"{Path(core).parent}:{os.environ['PATH']}"}
def run(command, directory):
    result = subprocess.run(["timeout", "300", "bash", "-euo", "pipefail", "-c", command], cwd=directory, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        problems.append(f"this of SKILL.md failed{' because it took too long' if result.returncode == 124 else ''}: {command}")
    return result.stdout

# The commands of section 3, with their own exit codes. They record what the queries read. Then section 1, and those inside a line.
# Not the installation, which needs a release or minutes.
(commands,) = [block for block in blocks("sh") if "rusty-core sim" in block]
run(commands.replace('; echo "exit $?"; ', "\n"), work)
(check,) = [block for block in blocks("sh") if "--version" in block]
version = re.search(r'^  version: "(.*)"$', front, re.M)[1]
if not run(check, work).startswith(f"rusty-core {version}"):
    problems.append(f"the program that this commit makes is not the {version} of SKILL.md")
# A live core, as in section 4. Whatever it leaves running ends with its shell.
(live,) = [block for block in blocks("sh") if "serve" in block]
answers = run("trap 'kill $(jobs -p); wait' EXIT\n" + live, work)
for part in ("run: run-1", "run: run-2", "phone-1", "visitor", "Registered", "RECORDING_STATE_COMPLETE"):
    if part not in answers:
        problems.append(f"the live core of SKILL.md never answers with {part}")
if not (work / "live/recording-1/manifest.json").exists():
    problems.append("the live core of SKILL.md leaves no complete recording")

# Each command, call, option and field that the program knows is in a table of SKILL.md, and nothing else.
def ask(*arguments):
    return subprocess.run([core, *arguments, "--help"], stdout=subprocess.PIPE, text=True, check=True).stdout
def cells(heading):
    rows = text.split(f"\n| {heading} | ", 1)[1].split("\n\n", 1)[0].splitlines()[2:]
    ticked = [[re.findall(r"`([^`]+)`", cell) for cell in row.split("|")[1:3]] for row in rows]
    return [(names or [row.split("|")[1].strip()], values) for row, (names, values) in zip(rows, ticked)]
def same(what, known, taught):
    known, taught = set(known), set(taught)
    if not known | taught:
        problems.append(f"this check finds no {what}, neither in the program nor in the skill")
    problems.extend(f"skills/rusty-core.md does not teach {what} {name}, which the program has" for name in sorted(known - taught))
    problems.extend(f"skills/rusty-core.md teaches {what} {name}, which the program does not have" for name in sorted(taught - known))
option = r"(?<![\w-])--[a-z][a-z-]*"
of_call = ask("call").split("\nCalls, each", 1)
# In the usage, options of several commands have a paragraph of their own, which names these commands. `call` has its own help.
usage = re.split(r"^(?:  rusty-core |    (?=--))", ask(), flags=re.M)[1:]
shared = [part for part in usage if part.startswith("--max-")]
known = {part.split()[0]: re.findall(option, part) for part in usage if not part.startswith("--") and part.split()[0] != "call"}
alone = [name for part in usage if part.startswith("--") and part not in shared for name in re.findall(option, part)]
known |= {"call": [], "none": [*alone, "--help"], "with each of these five": [name for part in shared for name in re.findall(option, part)]}
rows = cells("Command")
taught = {name: options for names, options in rows for name in names}
same("the command", known, taught)
for name in known.keys() & taught.keys():
    if known[name] or taught[name]:
        same(f"the option of `{name}`", known[name], taught[name])
above = [name for names, _ in rows[:[names for names, _ in rows].index(["with each of these five"])] for name in names]
same("the command with limits", re.findall(r"[a-z]+", re.search(r"With ([^:]+):", " ".join(shared))[1].replace(" and ", " ")), above)
same("the option of `call`", set(re.findall(option, of_call[0])) | {"--help"}, re.findall(option, re.search(r"^Options of `call`:.*$", text, re.M)[0]))
calls = {name: fields for (name,), fields in cells("Call")}
same("the call", re.findall(r"^  ([a-z-]+)$", of_call[1], re.M), calls)
for call in calls:
    fields = subprocess.run([core, "call", call, "--help"], stdout=subprocess.PIPE, text=True).stdout
    known = re.findall(r"^  ([a-z_.]+)=\.\.\.$", fields, re.M)
    if known or calls[call]:
        same(f"the field of `call {call}`", known, calls[call])

inline = re.findall(r"`((?:rusty-core|printf|grep) [^`]+)`", text)
for command in inline:
    run(command, skill if command.startswith("grep") else work)
if problems:
    sys.exit("\n".join(f"error: {problem}" for problem in problems))
queries = [query for query in queries.replace("runs/first", str(work / "runs/first")).split(";\n") if query.strip()]
for query in queries:
    rows = duckdb.sql(query).fetchall()
    if not rows:
        problems.append(f"a query of SKILL.md finds nothing: {query}")
    if "Which phones got registered" in query and len(rows) != 21:  # phone-1 and the 20 meters.
        problems.append(f"SKILL.md finds {len(rows)} registered phones, but its scenario has 21")
print(f"{len(paths)} paths, {len(inline)} commands inside a line and {len(queries)} queries in SKILL.md")

if problems:
    sys.exit("\n".join(f"error: {problem}" for problem in problems))
PYTHON

# The published folder is that of the release that it names, or of the one that this commit makes.
folder=skills/rusty-core
version=$(sed -nE 's/^  version: "(.*)"$/\1/p' "$folder/SKILL.md" 2>/dev/null || true)
[[ -n $version ]] || version=$(sed -nE 's/^version = "(.*)"$/\1/p' Cargo.toml)
tag=refs/tags/v$version
# CI has only the last commit. A clone with the whole history has to keep it.
depth=()
[[ $(git rev-parse --is-shallow-repository) == false ]] || depth=(--depth 1)
git rev-parse --verify --quiet "$tag" >/dev/null || git fetch --quiet "${depth[@]}" origin "$tag:$tag" 2>/dev/null || true
[[ -z $(git status --porcelain --ignored -- "$folder") ]] || fail "$folder has changes that are not committed"
published=$(git rev-parse --verify --quiet "HEAD:$folder" || true)
if git rev-parse --verify --quiet "$tag" >/dev/null; then
  [[ $published == "$(git rev-parse --verify --quiet "$tag:$folder" || true)" ]] ||
    fail "$folder is not that of v$version. Only a release changes it. Edit skills/rusty-core.md or docs/ instead"
elif [[ -n $published ]]; then
  diff --recursive "$work/release" "$folder" ||
    fail "there is no v$version, and $folder is not what scripts/build-skill.sh makes. Only a release changes it"
fi
if [[ -n $published ]]; then
  echo "the skill works, and the published one is that of v$version"
else
  echo "the skill works, and none is published yet"
fi
