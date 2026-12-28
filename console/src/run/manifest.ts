import { members } from "./json.ts";

/** The versions of the directory and of the tables that this can read. */
const FORMAT = 1;
export const SCHEMA = 2;

/** Nothing in it that the page shows is longer. A hash has 64 characters. */
const LONGEST = 200;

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
  /** How many octets each table of events has. */
  octets?: { parquet: unknown; jsonl: unknown };
}

export function readManifest(text: string): Manifest {
  const known: unknown = JSON.parse(text);
  if (typeof known !== "object" || known === null || Array.isArray(known)) throw new Error("It is not an object.");
  const says = known as Record<string, unknown>;
  const word = (key: string) => {
    const value = says[key];
    if (typeof value !== "string") return {};
    if (value.length > LONGEST) throw new Error(`Its ${key} is too long.`);
    return { [key]: value };
  };
  const tables = (says.tables ?? {}) as Record<string, unknown>;
  const files = (says.files ?? {}) as Record<string, { octets?: unknown } | null | undefined>;
  const seed = /^\d{1,20}$/.exec(members(text).get("seed") ?? "")?.[0];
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
    octets: { parquet: files["events.parquet"]?.octets, jsonl: files["events.jsonl"]?.octets },
  };
}
