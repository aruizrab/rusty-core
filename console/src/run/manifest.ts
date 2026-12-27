import { members } from "./json.ts";

/** The versions of the directory and of the tables that this can read. */
const FORMAT = 1;
export const SCHEMA = 2;

/** What manifest.json says about a run, see docs/datasets.md. */
export interface Manifest {
  version?: string;
  commit?: string;
  scenario?: string;
  /** As text, because it can need all 64 bits. */
  seed?: string;
  /** If the dataset has a newer version than this console knows. */
  isNewer: boolean;
  repeatable: boolean;
  replacedIdentities: boolean;
  hiddenUserPackets: boolean;
  isFork: boolean;
  wasStopped: boolean;
}

export function readManifest(text: string): Manifest {
  const known: unknown = JSON.parse(text);
  if (typeof known !== "object" || known === null || Array.isArray(known)) throw new Error("It is not an object.");
  const says = known as Record<string, unknown>;
  const word = (key: string) => (typeof says[key] === "string" ? { [key]: says[key] } : {});
  const tables = (says.tables ?? {}) as Record<string, unknown>;
  const seed = members(text).get("seed");
  return {
    ...word("version"),
    ...word("commit"),
    ...word("scenario"),
    ...(seed !== undefined && { seed }),
    isNewer: Number(says.format) > FORMAT || Number(tables.schema) > SCHEMA,
    repeatable: says.repeatable !== false,
    replacedIdentities: says.replaced_identities === true,
    hiddenUserPackets: says.hidden_user_packets === true,
    isFork: "parent" in says,
    wasStopped: "stopped" in says,
  };
}
