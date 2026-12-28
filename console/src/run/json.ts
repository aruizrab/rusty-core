// Lines of a table in JSONL, read without losing digits: numbers can need all 64 bits, and
// JSON.parse rounds them.

/** No event of a real run has nearly as many values. */
const MOST_VALUES = 1_000_000;

/**
 * Reads JSON of a stranger. A bracket is one octet in the text and tens of them in memory, so a small file could take
 * more than the tab has, and that cannot be caught.
 */
// biome-ignore lint/suspicious/noExplicitAny: What is in it is checked where it is used.
export function parsed(text: string): any {
  let values = 0;
  // A shorter text cannot have more.
  for (let at = 0; at < text.length && text.length > MOST_VALUES; at++) {
    const sign = text.charCodeAt(at);
    if (sign === 0x5b || sign === 0x7b || sign === 0x2c) values += 1;
    if (values > MOST_VALUES) throw new Error("it has too many values.");
  }
  return JSON.parse(text);
}

/** An event has about a dozen members, and its `data` a few more. */
const MOST_MEMBERS = 1000;

/**
 * The members of an object with their values as they are written. Of text that is not JSON, those before the mistake, and
 * of an object with very many, the first ones.
 */
export function members(text: string): Map<string, string> {
  const found = new Map<string, string>();
  let depth = 0;
  let key = "";
  let start = 0;
  for (let at = 0; at < text.length && found.size < MOST_MEMBERS; at++) {
    const sign = text[at];
    if (sign === '"') {
      const from = at;
      for (at++; text[at] !== '"' && at < text.length; at++) if (text[at] === "\\") at++;
      if (depth !== 1 || start > 0) continue;
      try {
        key = JSON.parse(text.slice(from, at + 1));
      } catch {
        return found;
      }
    } else if (sign === "{" || sign === "[") depth++;
    else if (sign === ":" && depth === 1) start = at + 1;
    else if (sign === "}" || sign === "]" || sign === ",") {
      if (depth === 1 && start > 0) {
        found.set(key, text.slice(start, at).trim());
        start = 0;
      }
      if (sign !== ",") depth--;
    }
  }
  return found;
}

/** A copy of a short text that was cut out of a longer one, which would otherwise stay in memory with it. */
export function copied(text: string): string {
  return [...text].join("");
}

/** The same JSON on several lines, with every number as it was written. */
export function indent(text: string): string {
  let out = "";
  let depth = 0;
  const line = () => `\n${"  ".repeat(Math.min(Math.max(depth, 0), 40))}`;
  for (let at = 0; at < text.length; at++) {
    const sign = text[at] as string;
    if (sign === '"') {
      const from = at;
      for (at++; text[at] !== '"' && at < text.length; at++) if (text[at] === "\\") at++;
      out += text.slice(from, at + 1);
    } else if (sign === "{" || sign === "[") {
      const end = sign === "{" ? "}" : "]";
      let next = at + 1;
      while (/\s/.test(text[next] ?? "")) next++;
      if (text[next] === end) {
        at = next;
        out += sign + end;
      } else {
        depth++;
        out += sign + line();
      }
    } else if (sign === "}" || sign === "]") {
      depth--;
      out += line() + sign;
    } else if (sign === ",") out += `,${line()}`;
    else if (sign === ":") out += ": ";
    else if (!/\s/.test(sign)) out += sign;
  }
  return out;
}
