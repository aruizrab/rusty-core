import { kindNumber as kinds, type Role } from "../run/run.ts";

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

/** What happened at one node, without an arrow. */
export function Dot({ kind }: { kind: number }) {
  if (kind === kinds.fault) return <path class="bolt" d="M1-8-5 1H-1L-2 8 5-2H1Z" />;
  if (kind === kinds.timer_expired) {
    return (
      <>
        <circle class="clock" r="6" />
        <path class="hand" d="M0-3.5V0H3" />
      </>
    );
  }
  return <circle class="dot" r="3.5" />;
}

export function Icon({ kind }: { kind: number }) {
  return (
    <svg width="18" height="18" viewBox="-9 -9 18 18" aria-hidden="true">
      <Dot kind={kind} />
    </svg>
  );
}
