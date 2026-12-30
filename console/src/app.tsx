import { close, screen } from "./state.ts";
import { Legend } from "./ui/legend.tsx";
import { Layout, OpenRun, RunFacts } from "./ui/run.tsx";
import { Choose, ChoosePart, Reading, Start, useDrop } from "./ui/start.tsx";

/** The frame around everything that the console shows. */
export function App() {
  const now = screen.value;
  const isOver = useDrop();
  return (
    <>
      <header class="bar">
        <img src="mark.svg" alt="" width="28" height="28" />
        <h1>{now.is === "run" ? now.about.name : "Rusty Core console"}</h1>
        {now.is === "run" && (
          <>
            <Layout />
            {now.about.place && <span class="live">On a core {now.about.place}</span>}
            <Legend run={now.run} />
            <RunFacts about={now.about} />
            <button type="button" onClick={close}>
              Open another
            </button>
          </>
        )}
      </header>
      {now.is === "start" && <Start />}
      {now.is === "choose" && <Choose datasets={now.datasets} />}
      {now.is === "reading" && <Reading name={now.name} share={now.share} />}
      {now.is === "part" && <ChoosePart about={now.about} tried={now.tried} />}
      {now.is === "run" && <OpenRun {...now} />}
      {isOver && <div class="drop">Drop it to open it</div>}
    </>
  );
}
