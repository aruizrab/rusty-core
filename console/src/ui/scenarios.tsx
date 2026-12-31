import { useRef } from "preact/hooks";
import { EMPTY, textOf } from "../build/scenario.ts";
import { build, drafts, problem, runScenario } from "../state.ts";

/** More would only stop the page that shows it. The largest of the repository has a few thousand octets. */
const LARGEST = 1 << 20;

/** Those of the repository that come with the page, by the names of their files. */
const READY: [name: string, words: string][] = [
  ["moving-phones", "Phones on the move: they walk and drive between three gNBs"],
  ["faults", "Things go wrong: messages get lost, and a function restarts"],
  ["slices", "Network slices: not every phone gets what it asks for"],
  ["misbehaving-phones", "Phones that attack: they replay, flood and lie"],
  ["one-ping", "One phone, one ping: the shortest way through a whole network"],
];

const isReady = (name: string | null) => READY.some(([ready]) => ready === name);

async function load(name: string): Promise<string> {
  const answer = await fetch(`scenarios/${name}.yaml`).catch(() => undefined);
  if (!answer?.ok) throw new Error("The scenario could not be loaded.");
  return answer.text();
}

/** Starts one of them, because a button or an address says so. */
function runReady(name: string): void {
  void runScenario(name, () => load(name));
  // As long as it is open, so that it can be reloaded and shared.
  history.replaceState(null, "", `?run=${name}`);
}

/** `?run=moving-phones` starts that scenario, so that other pages can link to it. */
export function runFromAddress(): void {
  const name = new URLSearchParams(location.search).get("run");
  if (name === null) return;
  if (isReady(name)) runReady(name);
  else problem.value = "The address names a scenario that does not come with this page.";
}

export function Scenarios() {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <h2>Run a network in this browser</h2>
      <p>
        A whole 5G core with simulated gNBs and phones runs in this page. Play it, stop it at any message, and see why
        it was sent. Nothing leaves your computer.
      </p>
      <ul class="runs">
        {READY.map(([name, words]) => (
          <li key={name}>
            <button type="button" onClick={() => runReady(name)}>
              {words}
            </button>
          </li>
        ))}
      </ul>
      <h2>Build a network</h2>
      <p>Place gNBs and phones with the mouse, or write the scenario file. Both are the same.</p>
      <div class="choices">
        <button type="button" class="main" onClick={() => build("My network", EMPTY)}>
          Start with nothing
        </button>
        {drafts.value.map(({ name, history }) => (
          <button key={name} type="button" onClick={() => build(name, textOf(history))}>
            Go on with {name}
          </button>
        ))}
        <button type="button" onClick={() => input.current?.click()}>
          Choose a scenario file
        </button>
        <input
          ref={input}
          // Without `accept`, because phones know no type for these files and would not let anybody choose one.
          type="file"
          hidden
          onChange={async ({ currentTarget }) => {
            const [file] = currentTarget.files ?? [];
            currentTarget.value = "";
            problem.value = undefined;
            if (!file) return;
            if (file.size > LARGEST) {
              problem.value = `${file.name} is too large for a scenario. If it is a recorded run, open it further below.`;
            } else {
              // `file.text()` drops the byte order mark, and then it would also be gone when somebody saves the file.
              const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
              build(file.name, decoder.decode(await file.arrayBuffer()), true);
            }
          }}
        />
      </div>
    </>
  );
}
