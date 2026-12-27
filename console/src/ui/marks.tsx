import type { Role } from "../run/run.ts";

const NUT = "M0-7 6-3.5V3.5L0 7-6 3.5V-3.5Z";

/** The shape that tells nodes apart without color: phones are circles, gNBs squares on a corner, core functions hexagons. */
export function Shape({ of }: { of: Role | undefined }) {
  if (of === "phone") return <circle class="shape" r="5.5" />;
  if (of === "gnb") return <path class="shape" d="M0-7 7 0 0 7-7 0Z" />;
  if (of === "timeline") return <path class="shape" d="M-5.5-5.5H5.5V5.5H-5.5Z" />;
  return <path class="shape" d={NUT} />;
}

export function Mark({ of }: { of: Role | undefined }) {
  return (
    <svg class="mark" width="16" height="16" viewBox="-8 -8 16 16" aria-hidden="true">
      <Shape of={of} />
    </svg>
  );
}
