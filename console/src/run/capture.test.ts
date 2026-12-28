import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { describe, test } from "node:test";
import { canCapture, capture, messagesOf } from "./capture.ts";
import { load, open } from "./load.ts";
import type { Run } from "./run.ts";

const file = async (name: string) =>
  new File([await readFile(new URL(`../../example/${name}`, import.meta.url))], name);
const jsonl = await file("events.jsonl");
const events = (await jsonl.text())
  .trimEnd()
  .split("\n")
  .map((line) => JSON.parse(line));

/** Reads the file as draft-ietf-opsawg-pcapng-06 says, and what Wireshark needs in front of each message. */
async function readBack(blob: Blob) {
  const bytes = Buffer.from(await blob.arrayBuffer());
  const kinds: number[] = [];
  const names = new Map<string, string>();
  const packets: { time: number; id: number; protocol: string; from: string; to: string; octets: string }[] = [];
  for (let at = 0; at < bytes.length; ) {
    const [kind, length] = [bytes.readUInt32LE(at), bytes.readUInt32LE(at + 4)];
    assert.equal(length % 4, 0);
    assert.equal(bytes.readUInt32LE(at + length - 4), length, "the length stands at both ends");
    const body = bytes.subarray(at + 8, at + length - 4);
    kinds.push(kind);
    if (kind === 1) assert.deepEqual([body.readUInt16LE(0), options(body, 8).get(9)?.[0]], [252, 9]);
    if (kind === 4) {
      const value = options(body, 0).get(2) as Buffer;
      names.set(value.toString("hex", 0, 16), value.toString("utf8", 16, value.length - 1));
    }
    if (kind === 6) {
      const size = body.readUInt32LE(12);
      assert.equal(body.readUInt32LE(16), size);
      const packet = body.subarray(20, 20 + size);
      const tags = new Map<number, Buffer>();
      let next = 0;
      for (let tag = -1; tag !== 0; ) {
        tag = packet.readUInt16BE(next);
        const end = next + 4 + packet.readUInt16BE(next + 2);
        tags.set(tag, packet.subarray(next + 4, end));
        next = end;
      }
      const name = (tag: number) => names.get(tags.get(tag)?.toString("hex") ?? "") ?? "";
      packets.push({
        time: body.readUInt32LE(4) * 2 ** 32 + body.readUInt32LE(8),
        id: Number(
          options(body, 20 + Math.ceil(size / 4) * 4)
            .get(5)
            ?.readBigUInt64LE(),
        ),
        protocol: tags.get(12)?.toString().replace(/\0+$/, "") ?? "",
        from: name(22),
        to: name(23),
        octets: packet.toString("hex", next),
      });
    }
    at += length;
  }
  return { kinds, packets };
}

function options(body: Buffer, start: number): Map<number, Buffer> {
  const found = new Map<number, Buffer>();
  for (let at = start; ; ) {
    const [code, length] = [body.readUInt16LE(at), body.readUInt16LE(at + 2)];
    if (code === 0) return found;
    found.set(code, body.subarray(at + 4, at + 4 + length));
    at += 4 + Math.ceil(length / 4) * 4;
  }
}

const sent = (run: Run) =>
  Int32Array.from({ length: run.count }, (_, row) => row).filter(
    (row) => run.kinds[run.kind[row] as number] === "sent",
  );

const datasets = { Parquet: { parquet: await file("events.parquet") }, JSONL: { jsonl } };

describe("a capture file", () => {
  for (const [format, dataset] of Object.entries(datasets)) {
    test(`has each message with octets, from ${format}`, async () => {
      const { source } = await open({ name: "example", ...dataset });
      const { run } = await load(source, {}, () => {});
      const { file: blob, messages } = await capture(source, messagesOf(run, sent(run)));
      const { kinds, packets } = await readBack(blob);
      assert.deepEqual(kinds.slice(0, 3), [0x0a0d0d0a, 1, 4]);
      assert.equal(messages, packets.length);
      const protocols: Record<string, string> = { n1: "nas-5gs", n2: "ngap", n3: "gtp", n4: "pfcp" };
      const wanted = events
        .filter(({ kind, octets }) => kind === "sent" && octets)
        .map(({ id, time_ns: time, node: from, peer: to, interface: on, octets }) => {
          // The names of XnAP messages are those of its procedures. Packets in tunnels are G-PDUs or end markers.
          const isTunnel = on === "xn" && octets.startsWith("3");
          const protocol = protocols[on] ?? (on === "xn" ? (isTunnel ? "gtp" : "xnap") : "ip");
          return { time, id, protocol, from, to, octets };
        });
      assert.deepEqual(packets, wanted);
      assert.deepEqual([...new Set(packets.map(({ protocol }) => protocol))].sort(), [
        "gtp",
        "ip",
        "nas-5gs",
        "ngap",
        "pfcp",
        "xnap",
      ]);
    });
  }

  test("has packets between UPFs in tunnels", async () => {
    const messages = { places: [0], times: [5], ids: [3], from: [0], to: [1], interfaces: ["n9"], nodes: ["a", "b"] };
    const { file: blob } = await capture({ octets: async () => [Uint8Array.of(0x34)] }, messages);
    assert.ok(canCapture("n9"));
    const wanted = { time: 5, id: 3, protocol: "gtp", from: "a", to: "b", octets: "34" };
    assert.deepEqual((await readBack(blob)).packets, [wanted]);
  });

  test("says how many messages it has when some have no octets", async () => {
    const octets = async (places: number[]) => places.map((place) => (place === 1 ? Uint8Array.of(7) : undefined));
    const { messages } = await capture(
      { octets },
      {
        places: [0, 1],
        times: [5, 2 ** 33],
        ids: [0, 1],
        from: [0, 1],
        to: [1, 0],
        interfaces: ["n2", "n2"],
        nodes: ["a", "b"],
      },
    );
    assert.equal(messages, 1);
  });
});
