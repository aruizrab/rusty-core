import { computed } from "@preact/signals";
import { useMemo } from "preact/hooks";
import type { Play } from "./play.ts";

/** A value that follows from a playback. A run that goes on gets a new one, to which `useComputed` would not change. */
export function useFrom<T>(play: Play, value: (play: Play) => T): T {
  return useMemo(() => computed(() => value(play)), [play]).value;
}
