// Plays the steps of a run one after the other. In a simulation messages take no time, so a whole
// procedure happens at one moment, and the pace here is one for people.

/** How long a message takes on the screen, in milliseconds, for each speed. */
const PACES = { slow: 1400, normal: 700, fast: 250 };

/** The part of that time in which the message moves. Then it stays, so that one can read. */
const MOVING = 0.7;

const smooth = (part) => part * part * (3 - 2 * part);

export class Player {
  /** How many steps have started. The last of them is on the screen. */
  played = 0;
  isPlaying = false;
  speed = "normal";
  #run;
  #network;
  #onChange;
  #frame;
  #isStill = matchMedia("(prefers-reduced-motion: reduce)");

  /** @param {() => void} onChange Called when another step is on the screen, or playing starts or stops. */
  constructor(network, onChange) {
    this.#network = network;
    this.#onChange = onChange;
  }

  get run() {
    return this.#run;
  }

  /** The step on the screen, if there is one. */
  get step() {
    return this.#run?.steps[this.played - 1];
  }

  get isOver() {
    return this.#run !== undefined && this.played === this.#run.steps.length;
  }

  /** Shows a run after some of its steps. */
  open(run, played = 0) {
    this.#run = run;
    this.goTo(played);
  }

  play() {
    if (!this.#run || this.isPlaying) return;
    this.isPlaying = true;
    this.#next(this.isOver ? 0 : this.played);
  }

  pause() {
    this.isPlaying = false;
    this.goTo(this.played);
  }

  /** Shows the network after a number of steps, without playing them. */
  goTo(played) {
    cancelAnimationFrame(this.#frame);
    this.played = Math.min(Math.max(played, 0), this.#run.steps.length);
    this.#network.show(this.#run.stateAfter(this.played));
    if (this.step) this.#network.showStep(this.step, 1);
    else this.#network.rest();
    if (this.isPlaying) this.#next(this.played);
    else this.#onChange();
  }

  /** Plays the step with this number, and goes on with the one after it. */
  #next(number) {
    const step = this.#run.steps[number];
    if (!step) {
      this.isPlaying = false;
      this.#network.rest();
      return this.#onChange();
    }
    this.played = number + 1;
    const state = this.#run.stateAfter(this.played);
    const silence = this.#run.silenceBefore(number) ? 1.6 : 0;
    const start = this.#network.place;
    this.#onChange();
    let begun;
    let isShown = false;
    const draw = (now) => {
      begun ??= now;
      const pace = PACES[this.speed];
      const waited = (now - begun) / pace;
      if (waited < silence) {
        // Time passes: nothing is sent, and the phone walks on.
        this.#network.rest();
        const part = this.#isStill.matches ? 1 : waited / silence;
        this.#network.placePhone(start + (state.phone.place - start) * part);
      } else if (waited < silence + 1) {
        this.#network.placePhone(state.phone.place);
        const part = this.#isStill.matches ? 1 : Math.min((waited - silence) / MOVING, 1);
        this.#network.showStep(step, smooth(part));
        if (part === 1 && !isShown) {
          isShown = true;
          this.#network.show(state);
        }
      } else return this.#next(number + 1);
      this.#frame = requestAnimationFrame(draw);
    };
    cancelAnimationFrame(this.#frame);
    this.#frame = requestAnimationFrame(draw);
  }
}
