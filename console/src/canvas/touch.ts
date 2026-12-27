const FINGERS = globalThis.matchMedia?.("(pointer: coarse)");

/** The height of a line that can be chosen: enough for a finger where there is no mouse, as docs/style asks. */
export function lineHeight(forMouse: number): number {
  return FINGERS?.matches ? 44 : forMouse;
}
