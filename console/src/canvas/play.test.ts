import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { beforeEach, describe, test } from "node:test";
import { computed, signal } from "@preact/signals";
import { load, open } from "../run/load.ts";
import { kindNumber, NONE } from "../run/run.ts";
import { type Filter, show } from "../run/view.ts";
import { sentence } from "../text.ts";
import { Play, type Until } from "./play.ts";

const parquet = new File([await readFile(new URL("../../example/events.parquet", import.meta.url))], "events.parquet");
const { source } = await open({ name: "example", parquet });
const { run } = await load(source, {}, () => {});
const node = (name: string) => run.nodes.indexOf(name);
const phone1: Filter = {
  phone: node("phone-1"),
  groups: new Set(),
  procedure: undefined,
  from: 0,
  to: Number.POSITIVE_INFINITY,
  routine: false,
};

describe("a playback", () => {
  const filter = signal(phone1);
  let play = new Play(
    run,
    computed(() => show(run, filter.value).lines),
  );
  const now = () => (play.row.value === NONE ? "" : sentence(run, play.row.value));
  const finish = () => {
    for (let ticks = 0; play.moving.value; ticks++) {
      assert.ok(ticks < 10_000);
      play.tick(100);
    }
  };
  /** If it finds something. */
  const runs = (until: Until) => {
    play.runUntil(until);
    assert.ok(play.missing.value === undefined || play.missing.value === until);
    return play.missing.value === undefined;
  };
  beforeEach(() => {
    filter.value = phone1;
    play = new Play(
      run,
      computed(() => show(run, filter.value).lines),
    );
  });

  test("plays every line of the list, in order, and stops at the end", () => {
    const { lines } = show(run, phone1);
    const seen: number[] = [];
    play.play();
    while (play.moving.value) {
      const { row, is } = play.moving.value;
      if (is === "event" && seen.at(-1) !== row) seen.push(row);
      play.tick(50);
    }
    assert.deepEqual(
      seen,
      Array.from(lines).filter((row) => row !== NONE),
    );
    assert.equal(play.isPlaying.value, false);
    assert.equal(play.isAtEnd.value, true);
    play.play();
    assert.equal(play.row.value, NONE);
  });

  test("names a silence before what comes after it", () => {
    play.play();
    const first = play.moving.value;
    assert.ok(first?.is === "silent");
    assert.equal(first.length, 1e9);
    play.tick(899);
    assert.deepEqual([play.moving.value?.is, play.moving.value?.row], ["silent", first.row]);
    play.tick(2);
    assert.deepEqual([play.moving.value?.is, play.moving.value?.row], ["event", first.row]);
  });

  test("names no silence from before what is open", () => {
    const from = signal(0.4e9);
    const part = new Play(
      run,
      computed(() => show(run, phone1).lines),
      from,
    );
    part.play();
    assert.equal(part.moving.value?.is === "silent" && part.moving.value.length, 0.6e9);
    part.stop();
    from.value = 1e9;
    part.play();
    assert.equal(part.moving.value?.is, "event");
  });

  test("goes faster with more speed", () => {
    play.goTo(play.steps.value[0] as number);
    play.speed.value = 20;
    play.play();
    play.tick(760 * 3);
    const fast = play.at.value;
    play.goTo(play.steps.value[0] as number);
    play.speed.value = 1;
    play.play();
    play.tick(760 * 3);
    assert.ok(fast > play.at.value * 5, `${fast} steps and ${play.at.value}`);
  });

  test("goes one step on and back", () => {
    play.stepOn();
    finish();
    assert.equal(now(), "A step of the scenario begins");
    play.stepOn();
    finish();
    assert.equal(now(), "timeline sends Register to phone-1");
    play.stepOn();
    play.stepBack();
    assert.equal(now(), "timeline sends Register to phone-1", "back takes away what was on its way");
    play.stepOn();
    // The second press does not wait for the first, and both count.
    play.stepOn();
    assert.equal(now(), "phone-1 sends RegistrationRequest to west");
    finish();
    assert.equal(now(), "west sends InitialUeMessage to amf");
    for (let back = 0; back < 5; back++) play.stepBack();
    assert.equal(play.row.value, NONE);
  });

  test("pauses after the message that is on its way, and at once in a silence", () => {
    play.play();
    play.pause();
    assert.equal(play.row.value, NONE);
    assert.equal(play.moving.value, undefined);
    play.play();
    play.tick(1000);
    play.pause();
    finish();
    assert.equal(now(), "A step of the scenario begins");
  });

  test("runs until something happens", () => {
    assert.ok(runs("trouble"));
    assert.equal(play.isPlaying.value, false);
    finish();
    assert.equal(now(), "amf sends DownlinkNasTransport to west");
    assert.ok(runs("timer"));
    finish();
    assert.equal(now(), "The timer Authentication of amf runs out");
    assert.ok(runs({ nodes: new Set([node("smf")]) }));
    finish();
    assert.match(now(), /smf/);
    assert.ok(runs("report"));
    finish();
    assert.match(now(), /reports/);
    assert.ok(runs("end"));
    finish();
    assert.equal(play.isAtEnd.value, true);
    assert.equal(runs("report"), false);
    assert.equal(runs("end"), false);
    assert.equal(play.isAtEnd.value, true);
  });

  test("runs on from what moves", () => {
    const [first, second, third] = play.steps.value;
    play.goTo(first as number);
    play.stepOn();
    assert.equal(play.moving.value?.row, second);
    assert.ok(runs({ nodes: new Set(run.nodes.keys()) }));
    assert.equal(play.moving.value?.row, third);
  });

  test("runs until what a silence leads to", () => {
    const { value: steps } = play.steps;
    for (const [until, now] of [
      ["timer", "timer_expired"],
      ["end", undefined],
    ] as const) {
      const at = now ? steps.findIndex((row) => run.kind[row] === kindNumber[now]) : steps.length - 1;
      play.goTo(steps[at - 1] as number);
      play.play();
      while (play.moving.value?.is === "event" && play.moving.value.row < (steps[at] as number)) play.tick(10);
      if (now) assert.equal(play.moving.value?.is, "silent");
      play.moving.value = { is: "silent", row: steps[at] as number, length: 1e9, share: 0.5 };
      assert.ok(runs(until));
      assert.deepEqual([play.moving.value.is, play.moving.value.row], ["event", steps[at]]);
      assert.equal(runs("end"), now !== undefined, "while the last one moves, nothing is after it");
    }
  });

  test("says that nothing was found only as long as it is true", () => {
    play.goTo(play.steps.value.at(-1) as number);
    assert.equal(runs("trouble"), false);
    play.stepBack();
    assert.equal(play.missing.value, undefined);
    play.stepOn();
    assert.equal(play.missing.value, "trouble");
    play.goTo(NONE);
    assert.equal(play.missing.value, undefined);
    play.goTo(play.steps.value.at(-1) as number);
    filter.value = { ...phone1, routine: true };
    assert.equal(play.missing.value, undefined, "other steps can have what was missing");
    play.goTo(play.steps.value.at(-1) as number);
    assert.equal(runs("trouble"), false);
    play.goTo(NONE);
    assert.ok(runs("trouble"));
    finish();
    play.goTo(play.steps.value.at(-1) as number);
    assert.equal(play.missing.value, undefined, "what was found since then ends it");
  });

  test("does not say any more that nothing was found once the playback goes on", () => {
    play.goTo(NONE);
    // Nothing comes from this node.
    const until = { nodes: new Set([run.nodes.length]) };
    play.runUntil(until);
    assert.equal(play.missing.value, until);
    play.stepOn();
    assert.equal(play.missing.value, undefined);
    play.goTo(play.steps.value[3] as number);
    play.runUntil(until);
    assert.equal(play.missing.value, until);
    play.moving.value = { is: "silent", row: play.steps.value[4] as number, length: 1e9, share: 0.5 };
    assert.equal(play.missing.value, undefined, "not in a silence either");
    play.goTo(play.steps.value[4] as number);
    assert.equal(play.missing.value, undefined);
  });

  test("ends a playback with the step that moves", () => {
    play.goTo(play.steps.value[0] as number);
    play.play();
    const row = play.moving.value?.row;
    play.stepOn();
    assert.deepEqual([play.row.value, play.moving.value, play.isPlaying.value], [row, undefined, false]);
  });

  test("goes on from an event that the filters hide", () => {
    play.goTo(play.steps.value[10] as number);
    const row = play.row.value;
    filter.value = { ...phone1, groups: new Set(["N2"]) };
    assert.equal(play.row.value, row);
    play.stepOn();
    finish();
    assert.ok(play.row.value > row);
    assert.equal(run.interfaces[run.interface[play.row.value] as number], "n2");
    play.goTo(row);
    play.stepBack();
    assert.ok(play.row.value < row);
    assert.equal(run.interfaces[run.interface[play.row.value] as number], "n2");
  });

  test("does nothing without lines", () => {
    filter.value = { ...phone1, from: 1, to: 0 };
    play.play();
    play.stepOn();
    play.stepBack();
    assert.equal(play.isPlaying.value, false);
    assert.equal(play.moving.value, undefined);
    assert.equal(runs("end"), false);
  });

  test("shows what happened at the same moment as the last step, but nothing that is still to come", () => {
    for (const step of [0, 5, 20]) {
      const row = play.steps.value[step] as number;
      play.goTo(row);
      const { value: seen } = play.seen;
      assert.ok(seen >= row && seen < (play.steps.value[step + 1] as number));
      assert.equal(run.time[seen], run.time[row]);
    }
  });
});

describe("a playback of a run that goes on", () => {
  /** What there is of the run after so many events. */
  const part = (count: number, before?: Play, isLive = true) => {
    const some = { ...run, count, time: run.time.slice(0, count) };
    const lines = signal(show(run, phone1).lines.filter((row) => row < count));
    return new Play(some, lines, signal(0), { isLive, before });
  };
  const { lines } = show(run, phone1);
  const steps = lines.filter((row) => row !== NONE);
  const until = (at: number) => (steps[at] as number) + 1;
  const finish = (play: Play) => {
    while (play.moving.value) play.tick(100);
  };

  test("waits at the last event, and goes on from there", () => {
    const first = part(until(3));
    first.play();
    finish(first);
    assert.deepEqual([first.row.value, first.isPlaying.value], [steps[3], true]);
    const second = part(until(5), first);
    second.resume();
    assert.equal(second.moving.value?.row, steps[4]);
    finish(second);
    const last = part(until(5), second, false);
    last.resume();
    assert.deepEqual([last.row.value, last.isPlaying.value], [steps[5], false]);
  });

  test("goes one step on as soon as there is one", () => {
    const first = part(until(3));
    first.goTo(steps[3] as number);
    first.stepOn();
    assert.equal(first.wanted.value, "step");
    const second = part(until(6), first);
    second.resume();
    finish(second);
    assert.deepEqual([second.row.value, second.isPlaying.value, second.wanted.value], [steps[4], false, undefined]);
  });

  test("looks for something until it is there or the run is over", () => {
    const first = part(until(3));
    first.runUntil("timer");
    assert.deepEqual([first.wanted.value, first.missing.value], [{ until: "timer" }, undefined]);
    const all = part(run.count, first, false);
    all.resume();
    const found = all.moving.value?.row;
    if (found === undefined) assert.equal(all.missing.value, "timer");
    else assert.equal(run.kind[found], kindNumber.timer_expired);
    assert.equal(all.wanted.value, undefined);

    const second = part(until(3));
    second.runUntil("end");
    const end = part(run.count, second, false);
    end.resume();
    finish(end);
    assert.equal(end.row.value, steps.at(-1));
  });

  test("stops waiting when somebody does something else", () => {
    const play = part(until(3));
    play.runUntil("end");
    play.pause();
    assert.equal(play.wanted.value, undefined);
    play.goTo(steps[3] as number);
    play.stepOn();
    play.stepBack();
    assert.equal(play.wanted.value, undefined);
  });
});
