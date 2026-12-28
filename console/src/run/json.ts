// Lines of a table in JSONL, read without losing digits: numbers can need all 64 bits, and
// JSON.parse rounds them.

/** The members of an object with their values as they are written. Of text that is not JSON, those before the mistake. */
export function members(text: string): Map<string, string> {
  const found = new Map<string, string>();
  let depth = 0;
  let key = "";
  let start = 0;
  for (let at = 0; at < text.length; at++) {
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
