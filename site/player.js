// Plays the steps of a run one after the other. In a simulation messages take no time, so a whole procedure happens at
// one moment, and the pace here is one for people.

/** How long a message takes on the screen at normal speed, in seconds, and in which part of that it moves. */
const STEP = 1.1;
const MOVING = 0.72;
/** How long the screen waits when time passes without a message, in steps. */
const SILENCE = 1.5;

const smooth = (part) => part * part * (3 - 2 * part);

export class Player {
  /** How many steps have started. The last of them is on the screen. */
  played = 0;
  isPlaying = false;
  /** Whether one message travels, after which it stops. */
  isStepping = false;
  /** 1 is normal. */
  speed = 1;
  run;
  #stage;
  #onChange;
  #isStill;
  /** How far the step on the screen is: below 0 time passes, up to 1 it moves and rests. Nothing if it stands. */
  #phase;
  #from = 0;
  #state;

  /** @param stage What draws the network, if something does. */
  constructor(stage, onChange, isStill) {
    this.#stage = stage;
    this.#onChange = onChange;
    this.#isStill = isStill;
  }

  get step() {
    return this.run?.steps[this.played - 1];
  }

  get isOver() {
    return this.run !== undefined && this.played === this.run.steps.length;
  }

  open(run, played = 0) {
    this.run = run;
    this.goTo(played);
  }

  play() {
    if (!this.run || this.isPlaying) return;
    this.isPlaying = true;
    this.isStepping = false;
    // A message that was held on its way goes on.
    if (this.#phase === undefined) this.#begin(this.isOver ? 0 : this.played);
    this.#onChange();
  }

  /** Holds everything where it is. */
  pause() {
    this.isPlaying = false;
    this.#onChange();
  }

  /** Lets one message travel, and stops after it. */
  next() {
    if (!this.run || this.isOver) return;
    this.isPlaying = false;
    this.isStepping = true;
    this.#begin(this.played);
  }

  /** Shows the network after a number of steps, without playing them. */
  goTo(played) {
    this.played = Math.min(Math.max(played, 0), this.run.steps.length);
    this.#phase = undefined;
    this.isStepping = false;
    this.#stage?.show(this.run.stateAfter(this.played));
    if (this.step) this.#stage?.showStep(this.step, 1);
    else this.#stage?.rest();
    this.#onChange();
  }

  #begin(number) {
    if (number === 0) this.#stage?.show(this.run.stateAfter(0));
    if (!this.run.steps[number]) {
      this.isPlaying = this.isStepping = false;
      this.#phase = undefined;
      this.#stage?.rest();
      return this.#onChange();
    }
    this.played = number + 1;
    this.#state = this.run.stateAfter(this.played);
    this.#from = this.#stage?.place ?? 0;
    this.#phase = this.run.silenceBefore(number) ? -SILENCE : 0;
    this.#onChange();
  }

  /** Goes on by some seconds. */
  advance(seconds) {
    if (this.#phase === undefined || !(this.isPlaying || this.isStepping)) return;
    const before = this.#phase;
    this.#phase += (seconds * this.speed) / STEP;
    if (this.#phase < 0) {
      // Time passes: nothing is sent, and the phone walks on.
      this.#stage?.rest();
      const { place } = this.#state.phone;
      this.#stage?.placePhone(this.#isStill ? place : this.#from + (place - this.#from) * (1 + this.#phase / SILENCE));
      return;
    }
    const done = Math.min(this.#phase / MOVING, 1);
    this.#stage?.showStep(this.step, this.#isStill ? 1 : smooth(done));
    if (done === 1 && before < MOVING) this.#stage?.show(this.#state);
    if (this.#phase < 1) return;
    if (this.isStepping) {
      this.isStepping = false;
      this.#phase = undefined;
      this.#onChange();
    } else {
      // With few pictures per second, the time that is left belongs to the next message.
      const left = ((this.#phase - 1) * STEP) / this.speed;
      this.#begin(this.played);
      this.advance(left);
    }
  }
}
