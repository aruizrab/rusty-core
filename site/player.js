// Plays the steps of a run one after the other. In a simulation messages take no time, so a whole
// procedure happens at one moment, and the pace here is one for people.

/** How long a message takes on the screen at normal speed, in milliseconds. */
const PACE = 700;

/** The longest time between two pictures that counts. More means that the page was hidden or busy. */
const LONGEST = 100;

/** The part of that time in which the message moves. Then it stays, so that one can read. */
const MOVING = 0.7;

const smooth = (part) => part * part * (3 - 2 * part);

export class Player {
  /** How many steps have started. The last of them is on the screen. */
  played = 0;
  isPlaying = false;
  /** 1 is normal, and 2 is twice as fast. It can change while a message moves. */
  speed = 1;
  #run;
  #network;
  #onChange;
  #frame;
  /** The step that is being drawn, also while it is paused. */
  #current;
  /** When the last picture was drawn, if one was since things started to move. */
  #drawn;
  #isStill = matchMedia("(prefers-reduced-motion: reduce)");

  /** @param {() => void} onChange Called when another step is on the screen, or something starts or stops moving. */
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

  /** Whether the last step is on the screen, and done. */
  get isOver() {
    return this.#run !== undefined && !this.#current && this.played === this.#run.steps.length;
  }

  /** Whether something moves: the run plays, or one step does. */
  get isMoving() {
    return this.#frame !== undefined;
  }

  /** Shows a run after some of its steps. */
  open(run, played = 0) {
    this.#run = run;
    this.goTo(played);
  }

  play() {
    if (!this.#run || this.isPlaying) return;
    this.isPlaying = true;
    if (!this.#current) return this.#start(this.isOver ? 0 : this.played);
    this.#move();
    this.#onChange();
  }

  /** Stops where everything is. `play` goes on from there. */
  pause() {
    this.isPlaying = false;
    this.#stop();
    this.#onChange();
  }

  /** Plays only the next step. */
  next() {
    this.isPlaying = false;
    if (!this.isOver) this.#start(this.played);
  }

  /** Goes one step back, and plays that one again. */
  back() {
    this.isPlaying = false;
    if (this.played > 1) this.#start(this.played - 2);
    else this.goTo(0);
  }

  /** Shows the network after a number of steps, without playing them. */
  goTo(played) {
    this.#stop();
    this.#current = undefined;
    this.played = Math.min(Math.max(played, 0), this.#run.steps.length);
    this.#network.show(this.#run.stateAfter(this.played));
    if (this.step) this.#network.showStep(this.step, 1);
    else this.#network.rest();
    if (this.isPlaying) this.#start(this.played);
    else this.#onChange();
  }

  #move() {
    this.#stop();
    this.#frame = requestAnimationFrame(this.#draw);
  }

  #stop() {
    cancelAnimationFrame(this.#frame);
    this.#frame = undefined;
    this.#drawn = undefined;
  }

  /** Starts to draw the step with this number. */
  #start(number) {
    const step = this.#run.steps[number];
    if (!step) {
      this.isPlaying = false;
      this.#stop();
      this.#current = undefined;
      this.#network.rest();
      return this.#onChange();
    }
    this.played = number + 1;
    this.#network.show(this.#run.stateAfter(number));
    const state = this.#run.stateAfter(this.played);
    const start = this.#network.place;
    // Who asks for one step does not want to wait for it, unless there is something to see.
    const isWaiting = this.#run.silenceBefore(number) && (this.isPlaying || start !== state.phone.place);
    this.#current = { step, state, start, silence: isWaiting ? 1.6 : 0, waited: 0, isShown: false };
    this.#move();
    this.#onChange();
  }

  #draw = (now) => {
    const current = this.#current;
    const { step, state, start, silence } = current;
    current.waited += (Math.min(now - (this.#drawn ?? now), LONGEST) * this.speed) / PACE;
    this.#drawn = now;
    const { waited } = current;
    if (waited < silence) {
      // Time passes: nothing is sent, and the phone walks on.
      this.#network.rest();
      const part = this.#isStill.matches ? 1 : waited / silence;
      this.#network.placePhone(start + (state.phone.place - start) * part);
    } else {
      this.#network.placePhone(state.phone.place);
      const part = this.#isStill.matches ? 1 : Math.min((waited - silence) / MOVING, 1);
      this.#network.showStep(step, smooth(part));
      if (part === 1 && !current.isShown) {
        current.isShown = true;
        this.#network.show(state);
      }
      if (part === 1 && !this.isPlaying) {
        this.#stop();
        this.#current = undefined;
        return this.#onChange();
      }
      if (waited >= silence + 1) return this.#start(this.played);
    }
    this.#frame = requestAnimationFrame(this.#draw);
  };
}
