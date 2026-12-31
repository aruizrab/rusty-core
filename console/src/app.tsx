import { Builder } from "./build/builder.tsx";
import { build, close, draft, screen, source } from "./state.ts";
import { Legend } from "./ui/legend.tsx";
import { Layout, OpenRun, RunFacts } from "./ui/run.tsx";
import { Choose, ChoosePart, Reading, Start, useDrop } from "./ui/start.tsx";

/** The frame around everything that the console shows. */
export function App() {
  const now = screen.value;
  const isOver = useDrop();
  const origin = source.value;
  return (
    <>
      <header class="bar">
        <img src="mark.svg" alt="" width="28" height="28" />
        <h1>{now.is === "run" ? now.about.name : now.is === "build" ? draft.value?.name : "Rusty Core console"}</h1>
        {now.is === "run" && (
          <>
            <Layout />
            {now.about.place && <span class="live">On a core {now.about.place}</span>}
            <Legend run={now.run} />
            <RunFacts about={now.about} />
            {origin && (
              <button type="button" onClick={() => build(origin.name, origin.text)}>
                Change it
              </button>
            )}
            <button type="button" onClick={close}>
              Open another
            </button>
          </>
        )}
        {now.is === "build" && (
          <button type="button" onClick={close}>
            Close
          </button>
        )}
      </header>
      {now.is === "start" && <Start />}
      {now.is === "build" && draft.value && <Builder {...draft.value} />}
      {now.is === "choose" && <Choose datasets={now.datasets} />}
      {now.is === "reading" && <Reading name={now.name} share={now.share} />}
      {now.is === "part" && <ChoosePart about={now.about} tried={now.tried} />}
      {now.is === "run" && <OpenRun {...now} />}
      {isOver && <div class="drop">Drop it to open it</div>}
    </>
  );
}
