const FINGERS = globalThis.matchMedia?.("(pointer: coarse)");

/** If people use a finger, and not a mouse. */
export function isForFingers(): boolean {
  return FINGERS?.matches ?? false;
}

/** The height of a line that can be chosen: enough for a finger where there is no mouse, as docs/style asks. */
export function lineHeight(forMouse: number): number {
  return isForFingers() ? 44 : forMouse;
}
