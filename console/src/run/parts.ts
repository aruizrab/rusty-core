// What the parts of a network are called in full, and what each is for, for people who do not know 5G well.
import type { Role, Run } from "./run.ts";

export interface Part {
  name: string;
  does: string;
}

/** Full names and tasks as in TS 23.501 §6.2.1 to §6.2.4, §6.2.7, §6.2.8, §6.2.14 and §6.2.15, by what the function is usually called. */
const FUNCTIONS: Record<string, Part> = {
  amf: {
    name: "Access and Mobility Management Function",
    does: "Registers phones, checks that they may use the network, and knows where to reach them. All signaling of phones goes through it.",
  },
  ausf: { name: "Authentication Server Function", does: "Checks that a phone is who it says it is." },
  udm: {
    name: "Unified Data Management",
    does: "Knows the subscribers: their identities, their keys and what each may use.",
  },
  nssf: {
    name: "Network Slice Selection Function",
    does: "Chooses which slices of the network serve a phone.",
  },
  nsacf: {
    name: "Network Slice Admission Control Function",
    does: "Counts the phones and the data sessions in a slice, and says when it is full.",
  },
  pcf: { name: "Policy Control Function", does: "Decides the rules for phones and their traffic, such as priorities." },
  eir: {
    name: "5G-Equipment Identity Register",
    does: "Knows the devices that may not use the network, such as stolen ones.",
  },
  smf: {
    name: "Session Management Function",
    does: "Opens, changes and closes data sessions, gives phones their IP addresses, and tells the UPF what to do.",
  },
  upf: {
    name: "User Plane Function",
    does: "Carries the packets of phones between the gNBs and the data network.",
  },
  internet: {
    name: "Data network",
    does: "Stands for what phones want to reach, such as the internet. It is outside of the 5G network.",
  },
};

/** TS 38.300 §3.2 says what a gNB is, and has no longer name for it. */
const GNB: Part = {
  name: "Base station of 5G",
  does: "Talks to phones by radio, and connects them to the core.",
};

const PHONE: Part = {
  name: "Phone",
  does: "Any device with a SIM. 3GPP calls it user equipment (UE).",
};

const TIMELINE: Part = {
  name: "Timeline of the scenario",
  does: "Tells phones and gNBs what to do and when. It is not a part of the network.",
};

const CORE: Part = {
  name: "Functions and servers",
  does: "So many of them that they stand together here.",
};

/** What a mark for these nodes stands for. Phones and gNBs are only together with their like, and functions with any other. */
export function partOfAll(run: Run, nodes: ArrayLike<number>): Part | undefined {
  const first = nodes[0];
  if (first === undefined) return undefined;
  return nodes.length > 1 && run.roles[first] === "function" ? CORE : partOf(run, first);
}

/** What a node is, or undefined for a function that the console does not know. */
export function partOf(run: Run, node: number): Part | undefined {
  const role = run.roles[node];
  if (role === "phone") return PHONE;
  if (role === "gnb") return GNB;
  if (role === "timeline") return TIMELINE;
  const name = run.parts[node] as string;
  return Object.hasOwn(FUNCTIONS, name) ? FUNCTIONS[name] : undefined;
}

/** The names of interfaces as in TS 23.501 §4.2.7 and TS 38.300 §4.3, by the color that they share. */
export const LINES = [
  { group: "N1", names: "N1 and radio", does: "Phones with the AMF and with their gNB" },
  { group: "N2", names: "N2 and Xn", does: "gNBs with the AMF, and with each other" },
  { group: "N3", names: "N3 and N6", does: "Packets of phones, from the gNB to the UPF and on to the data network" },
  { group: "N4", names: "N4", does: "The SMF tells the UPF what to do with packets" },
  { group: "SBI", names: "SBI", does: "Core functions with each other" },
] as const;

/** One entry for each kind of part that the run has, in the order in which the page shows them. */
export function partsIn(run: Run): { names: string; role: Role; part: Part }[] {
  const found = new Map<Part, { names: Set<string>; role: Role }>();
  for (const [node, role] of run.roles.entries()) {
    const part = partOf(run, node);
    if (!part) continue;
    const names = role === "phone" ? "phone" : role === "gnb" ? "gNB" : (run.nodes[node] as string);
    const entry = found.get(part) ?? { names: new Set<string>(), role };
    entry.names.add(names);
    found.set(part, entry);
  }
  const order: Role[] = ["phone", "gnb", "function", "timeline"];
  return [...found]
    .map(([part, { names, role }]) => ({
      names:
        names.size > 3
          ? `${[...names].slice(0, 2).join(", ")} and ${(names.size - 2).toLocaleString("en")} more`
          : [...names].join(", "),
      role,
      part,
    }))
    .sort((a, b) => order.indexOf(a.role) - order.indexOf(b.role));
}
