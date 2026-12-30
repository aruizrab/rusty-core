// Reads numbers one after the other, and never behind the end.
import { Damage } from "./snappy.ts";

export class Octets {
  at = 0;
  readonly all: Uint8Array;
  readonly #view: DataView;

  constructor(octets: Uint8Array) {
    this.all = octets;
    this.#view = new DataView(octets.buffer, octets.byteOffset, octets.byteLength);
  }

  get left(): number {
    return this.all.length - this.at;
  }

  /** So many octets as they are, without a copy. */
  take(length: number): Uint8Array {
    const from = this.skip(length);
    return this.all.subarray(from, this.at);
  }

  byte(): number {
    return this.#view.getUint8(this.skip(1));
  }

  /** Four octets, the lowest first. */
  int(): number {
    return this.#view.getUint32(this.skip(4), true);
  }

  /** Eight octets, the lowest first. */
  long(): bigint {
    return this.#view.getBigUint64(this.skip(8), true);
  }

  /** Seven bits in each octet, the lowest first. */
  varint(): number {
    let value = 0;
    for (let factor = 1; factor < 2 ** 35; factor *= 128) {
      const octet = this.byte();
      value += (octet & 127) * factor;
      if (octet < 128) return value;
    }
    throw new Damage("a number in it is too long");
  }

  /** The same for up to 64 bits, where the lowest bit is the sign. */
  zigzag(): bigint {
    let value = 0n;
    for (let shift = 0n; shift < 70n; shift += 7n) {
      const octet = this.byte();
      value |= BigInt(octet & 127) << shift;
      if (octet < 128) return (value >> 1n) ^ -(value & 1n);
    }
    throw new Damage("a number in it is too long");
  }

  /** Goes on behind the next `length` octets, and says where they start. */
  skip(length: number): number {
    if (!(length >= 0 && length <= this.left)) throw new Damage("something in it is longer than the file says");
    const from = this.at;
    this.at += length;
    return from;
  }
}
