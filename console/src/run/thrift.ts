// The compact protocol of Thrift, in which a Parquet file says what is in it:
// https://github.com/apache/thrift/blob/master/doc/specs/thrift-compact-protocol.md.
//
// Whoever reads says what to do with each field, and the others are passed over. So nothing takes
// memory that nobody asked for.
import type { Octets } from "./octets.ts";
import { Damage } from "./snappy.ts";

const [YES, NO, BYTE, SHORT, LONG, DOUBLE, BINARY, LIST, SET, STRUCT] = [1, 2, 3, 4, 6, 7, 8, 9, 10, 12];
/** Parquet needs six. */
const DEEPEST = 16;

/** One value, which has to be read once or not at all. */
export class Field {
  readonly #from: Octets;
  readonly #type: number;
  readonly #depth: number;
  #isRead = false;

  constructor(from: Octets, type: number, depth: number) {
    if (depth > DEEPEST) throw new Damage("its index is too deep");
    this.#from = from;
    this.#type = type;
    this.#depth = depth;
  }

  isTrue(): boolean {
    if (this.#type !== YES) this.#expect(NO);
    this.#isRead = true;
    return this.#type === YES;
  }

  number(): number {
    this.#expect(SHORT, LONG);
    return Number(this.#from.zigzag());
  }

  octets(): Uint8Array {
    this.#expect(BINARY, BINARY);
    return this.#from.take(this.#from.varint());
  }

  text(): string {
    return new TextDecoder().decode(this.octets());
  }

  list(each: (value: Field) => void): void {
    this.#expect(LIST, SET);
    const head = this.#from.byte();
    const length = head >> 4 === 15 ? this.#from.varint() : head >> 4;
    // Only in a list, yes and no have an octet of their own.
    const type = (head & 15) === YES || (head & 15) === NO ? BYTE : head & 15;
    for (let at = 0; at < length; at++) {
      const value = new Field(this.#from, type, this.#depth + 1);
      each(value);
      value.pass();
    }
  }

  struct(each: (id: number, field: Field) => void): void {
    this.#expect(STRUCT, STRUCT);
    readStruct(this.#from, each, this.#depth);
  }

  /** Goes on behind the value if nobody has read it. */
  pass(): void {
    if (this.#isRead) return;
    if (this.#type === STRUCT) this.struct(() => {});
    else if (this.#type === LIST || this.#type === SET) this.list(() => {});
    else if (this.#type === BINARY) this.octets();
    else if (this.#type === DOUBLE) this.#from.take(8);
    else if (this.#type === BYTE) this.#from.byte();
    else if (this.#type === YES || this.#type === NO) this.isTrue();
    else this.number();
    this.#isRead = true;
  }

  #expect(first: number, last = first): void {
    if (this.#type < first || this.#type > last) throw new Damage("its index says something else than it should");
    this.#isRead = true;
  }
}

export function readStruct(from: Octets, each: (id: number, field: Field) => void, depth = 0): void {
  let id = 0;
  for (;;) {
    const head = from.byte();
    if (head === 0) return;
    id = head >> 4 === 0 ? Number(from.zigzag()) : id + (head >> 4);
    const field = new Field(from, head & 15, depth + 1);
    each(id, field);
    field.pass();
  }
}
