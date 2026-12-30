import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { beforeEach, describe, test } from "node:test";
import { isTrouble, type Until } from "./canvas/play.ts";
import { load, open } from "./run/load.ts";
import { NONE } from "./run/run.ts";
import { spanOf } from "./run/view.ts";
import {
  choose,
  chosen,
  current,
  follow,
  groups,
  moreToShow,
  phone,
  play,
  procedure,
  screen,
  span,
  trail,
} from "./state.ts";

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

  test("waits for a live run only if what comes can be in the span that is shown", () => {
    const { start, end } = spanOf(run);
    screen.value = { is: "run", about, part: {}, ...loaded, isLive: true };
    assert.ok(player().isLive);
    player().goTo(step(2));
    span.value = { from: start, to: end - 1 };
    assert.ok(!player().isLive);
    assert.equal(player().row.value, step(2), "the playback stays where it is");
    player().play();
    player().tick(1e9);
    assert.ok(!player().isPlaying.value, "it stops at the end of the span");
    span.value = { from: start, to: end };
    assert.ok(player().isLive);
  });

  test("stops waiting when the span is made shorter", () => {
    const { start, end } = spanOf(run);
    screen.value = { is: "run", about, part: {}, ...loaded, isLive: true };
    player().runUntil("end");
    assert.ok(player().wanted.value);
    span.value = { from: start, to: end - 1 };
    assert.equal(player().wanted.value, undefined);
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

test("a search that finds nothing offers to look without the filters if they hide it, or else in the whole network", () => {
  const whole = { from: spanOf(run).start, to: spanOf(run).end };
  const bus = run.nodes.indexOf("bus-1");
  screen.value = { is: "run", about, part: {}, ...loaded };
  follow(bus);
  span.value = whole;
  const player = () => play.value as NonNullable<typeof play.value>;
  const search = (until: Until) => {
    player().goTo(NONE);
    player().runUntil(until);
    return moreToShow.value?.offer;
  };
  const faults = player().steps.value.filter((row) => isTrouble(run, row));
  const [first, last] = [faults[0], faults.at(-1)] as [number, number];
  const timeOf = (row: number) => run.time[row] as number;
  const filters = [
    () => {
      groups.value = new Set(["Commands"]);
    },
    () => {
      procedure.value = 0;
    },
    () => {
      span.value = { ...whole, from: timeOf(last) + 1 };
    },
    () => {
      span.value = { ...whole, to: timeOf(first) - 1 };
    },
  ];
  for (const set of filters) {
    assert.equal(search("trouble"), undefined, "it finds the fault");
    set();
    assert.equal(search("trouble"), "Look without filters");
    moreToShow.value?.look();
    assert.deepEqual([groups.value.size, procedure.value, span.value, phone.value], [0, undefined, whole, bus]);
    assert.equal(player().moving.value?.row, first, "it goes on with the search");
  }
  // The end of the span decides if a live run can go on, and a playback that can is another one.
  screen.value = { is: "run", about, part: {}, ...loaded, isLive: true };
  filters[3]?.();
  const before = player();
  assert.equal(search("trouble"), "Look without filters");
  moreToShow.value?.look();
  assert.notEqual(player(), before);
  assert.equal(player().moving.value?.row, first, "it goes on with the search in the new one");
  screen.value = { is: "run", about, part: {}, ...loaded };
  // Nothing like that comes for this phone at all, or it was before, or it happens right now.
  const none = { nodes: new Set<number>() };
  groups.value = new Set(["Commands"]);
  assert.equal(search(none), "Look in the whole network");
  player().goTo(run.count - 1);
  player().runUntil("trouble");
  assert.equal(moreToShow.value?.offer, "Look in the whole network");
  moreToShow.value?.look();
  assert.equal(phone.value, undefined);
  assert.equal(search(none), undefined);

  follow(bus);
  groups.value = new Set(["Faults"]);
  player().goTo(last - 1);
  player().runUntil("trouble");
  assert.equal(player().moving.value?.row, last);
  player().runUntil("trouble");
  assert.equal(moreToShow.value?.offer, "Look in the whole network");
});
