import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { beforeEach, describe, test } from "node:test";
import { load, open } from "./run/load.ts";
import { NONE } from "./run/run.ts";
import { spanOf } from "./run/view.ts";
import { choose, chosen, current, follow, phone, play, screen, span, trail } from "./state.ts";

const parquet = new File([await readFile(new URL("../example/events.parquet", import.meta.url))], "events.parquet");
const { source, about } = await open({ name: "example", parquet });
const loaded = await load(source, {}, () => {});
const { run } = loaded;

describe("the place in the run", () => {
  const player = () => play.value as NonNullable<typeof play.value>;
  const step = (at: number) => player().steps.value[at] as number;
  const places = () => [player().row.value, chosen.value, current.value];
  const nowhere = [NONE, undefined, undefined];

  beforeEach(() => {
    const { start, end } = spanOf(run);
    phone.value = run.nodes.indexOf("bus-1");
    span.value = { from: start, to: end };
    trail.value = [];
    screen.value = { is: "run", about, part: {}, ...loaded };
    player().goTo(NONE);
  });

  test("is the same for the canvas, the list and the details", () => {
    choose(step(5));
    assert.deepEqual(places(), [step(5), step(5), step(5)]);
    player().stepBack();
    assert.deepEqual(places(), [step(4), step(4), step(4)]);
    trail.value = trail.value.slice(0, -1);
    assert.deepEqual(places(), [step(5), step(5), step(5)]);
    player().runUntil("end");
    player().tick(1000);
    const last = step(player().steps.value.length - 1);
    assert.deepEqual(places(), [last, last, last]);
  });

  test("is nowhere before the first event, whatever leads there", () => {
    choose(step(5));
    player().goTo(NONE);
    assert.deepEqual(places(), nowhere);
    choose(step(0));
    player().stepBack();
    assert.deepEqual(places(), nowhere);
    choose(step(player().steps.value.length - 1));
    player().play();
    player().pause();
    assert.deepEqual(places(), nowhere);
  });

  test("goes to an event that was open before, too", () => {
    choose(step(5));
    player().play();
    player().tick(3000);
    assert.ok((player().row.value as number) > step(5));
    choose(step(5));
    assert.equal(player().isPlaying.value, false);
    assert.deepEqual(places(), [step(5), step(5), step(5)]);
    player().stepOn();
    choose(step(5));
    assert.equal(player().moving.value, undefined);
    player().goTo(NONE);
    choose(step(5));
    assert.deepEqual(places(), [step(5), step(5), step(5)]);
    assert.deepEqual(trail.value, [step(5)]);
  });

  test("stays when another phone is followed, without the event of the old one", () => {
    choose(step(5));
    const row = step(5);
    follow(run.nodes.indexOf("phone-1"));
    assert.deepEqual(places(), [row, undefined, undefined]);
  });
});
