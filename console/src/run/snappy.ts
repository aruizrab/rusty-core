// Decompresses the pages of a Parquet file, in the format of
// https://github.com/google/snappy/blob/main/format_description.txt.

/** What is wrong with a damaged file, in words for people. */
export class Damage extends Error {}

/** Three octets become 64 at the most, so whoever promises more than this only wants the memory. */
const MOST_FROM_ONE = 22;
/** Usual pages have a million octets. */
const LARGEST_PAGE = 1_000_000_000;

/** The octets that `input` stands for, which have to be `length`. */
export function decompress(input: Uint8Array, length: number): Uint8Array {
  if (length < 0 || length > input.length * MOST_FROM_ONE) {
    throw new Damage(`a page of it cannot have ${length} octets`);
  }
  if (length > LARGEST_PAGE) throw new Damage("a page of it is too large");
  const output = new Uint8Array(length);
  let from = 0;
  let to = 0;
  /** A number of this many octets, the lowest first. */
  const number = (octets: number): number => {
    if (from + octets > input.length) throw damaged();
    let value = 0;
    for (let at = 0; at < octets; at++) value += (input[from + at] as number) * 256 ** at;
    from += octets;
    return value;
  };
  // It starts with its length, which the page also says.
  while (number(1) > 127);
  while (from < input.length) {
    const tag = number(1);
    const kind = tag & 3;
    if (kind === 0) {
      const short = tag >> 2;
      const size = (short < 60 ? short : number(short - 59)) + 1;
      if (from + size > input.length || to + size > length) throw damaged();
      output.set(input.subarray(from, from + size), to);
      from += size;
      to += size;
      continue;
    }
    const size = kind === 1 ? ((tag >> 2) & 7) + 4 : (tag >> 2) + 1;
    const back = kind === 1 ? ((tag >> 5) << 8) + number(1) : number(kind === 2 ? 2 : 4);
    if (back === 0 || back > to) throw damaged();
    // Nothing is written behind the end, and the length is wrong then. What it copies can be what it has just written, so it goes one by one.
    if (back >= size) output.copyWithin(to, to - back, to - back + size);
    else for (let at = 0; at < size; at++) output[to + at] = output[to + at - back] as number;
    to += size;
  }
  if (to !== length) throw damaged();
  return output;
}

function damaged(): Damage {
  return new Damage("a page of it cannot be decompressed");
}
