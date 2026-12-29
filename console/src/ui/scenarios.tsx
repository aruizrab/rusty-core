import { useSignal } from "@preact/signals";
import { useEffect, useRef } from "preact/hooks";
import { problem, runScenario, screen } from "../state.ts";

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

async function textOf(name: string): Promise<string> {
  const answer = await fetch(`scenarios/${name}.yaml`).catch(() => undefined);
  if (!answer?.ok) throw new Error("The scenario could not be loaded.");
  return answer.text();
}

/** Starts one of them, because a button or an address says so. */
function runReady(name: string): void {
  void runScenario(name, () => textOf(name));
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

/** What was written last, so that a mistake can be corrected. */
let draft: { name: string; text: string } | undefined;

export function Scenarios() {
  const own = useSignal(draft);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    draft = own.value;
  }, [own.value]);
  const write = async (name: string) => {
    const before = own.value;
    const text = await textOf(name).catch((error: Error) => error);
    // Something else may have been chosen meanwhile.
    if (own.value !== before || screen.value.is !== "start") return;
    if (text instanceof Error) problem.value = text.message;
    else own.value = { name, text };
  };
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
      {own.value ? (
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (!own.value) return;
            const { name, text } = own.value;
            void runScenario(name, () => text);
          }}
        >
          <label class="own">
            Your scenario, in{" "}
            <a target="_blank" href="https://github.com/aruizrab/rusty-core/blob/main/docs/scenarios.md" rel="noopener">
              this format
            </a>
            <textarea
              rows={16}
              spellcheck={false}
              autocapitalize="off"
              autocorrect="off"
              value={own.value.text}
              onInput={({ currentTarget }) => {
                own.value = { name: "Your scenario", text: currentTarget.value };
              }}
            />
          </label>
          <div class="choices">
            <button type="submit" class="main">
              Run it
            </button>
            <button
              type="button"
              onClick={() => {
                own.value = undefined;
              }}
            >
              Close it
            </button>
          </div>
        </form>
      ) : (
        <div class="choices">
          <button type="button" onClick={() => write("one-ping")}>
            Write your own
          </button>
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
              } else own.value = { name: file.name, text: await file.text() };
            }}
          />
        </div>
      )}
    </>
  );
}
