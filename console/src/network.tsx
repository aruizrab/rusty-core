// The network canvas with its player for any page, without the rest of the console. The page needs the
// tokens of docs/style and network.css, and worker.js next to this file.
import { computed, signal } from "@preact/signals";
import { render } from "preact";
import { NetworkCanvas } from "./canvas/drawing.tsx";
import { Play } from "./canvas/play.ts";
import { Player, playerKey } from "./canvas/player.tsx";
import type { Dataset } from "./run/files.ts";
import { Reader } from "./run/reader.ts";
import { show } from "./run/view.ts";

/** Shows a run inside of the element, first with one phone. Calling the result takes it away. */
export async function showNetwork(element: HTMLElement, dataset: Dataset, first?: string): Promise<() => void> {
  const reader = new Reader();
  try {
    await reader.open(dataset);
    const { run } = await reader.load({}, () => {});
    const node = run.nodes.indexOf(first ?? "");
    const phone = signal(run.roles[node] === "phone" ? node : run.phones[0]?.node);
    const lines = computed(() => {
      const all = { groups: new Set<never>(), procedure: undefined, from: 0, to: Number.POSITIVE_INFINITY };
      return show(run, { ...all, phone: phone.value, routine: false }).lines;
    });
    const play = new Play(run, lines);
    const Part = () => (
      // biome-ignore lint/a11y/noStaticElementInteractions: The buttons in it do the same as the keys.
      <div class="network" onKeyDown={(event) => playerKey(play, event)}>
        <NetworkCanvas
          play={play}
          phone={phone.value}
          chosen={play.row.value < 0 ? undefined : play.row.value}
          onFollow={(next) => {
            phone.value = next;
          }}
          onChoose={(row) => play.goTo(row)}
          isPart
        />
        <Player play={play} />
      </div>
    );
    render(<Part />, element);
    return () => {
      play.stop();
      render(null, element);
    };
  } finally {
    // All that the canvas shows is in the page now.
    reader.close();
  }
}
