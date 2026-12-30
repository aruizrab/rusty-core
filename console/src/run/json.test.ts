import assert from "node:assert/strict";
import { test } from "node:test";
import { indent, members, parsed } from "./json.ts";

test("members are as they are written", () => {
  const text = '{"id": 18446744073709551615, "a\\"b":"x,}\\\\", "data":{"id":1.50,"c":[1,{"d":"]"}]} ,"last":null}';
  assert.deepEqual(
    [...members(text)],
    [
      ["id", "18446744073709551615"],
      ['a"b', '"x,}\\\\"'],
      ["data", '{"id":1.50,"c":[1,{"d":"]"}]}'],
      ["last", "null"],
    ],
  );
  assert.deepEqual([...members("{}")], []);
  // The column `data` of a damaged file can hold anything.
  assert.deepEqual([...members('{"a":1,"b')], [["a", "1"]]);
  assert.deepEqual([...members("]}{,:")], []);
});

test("indented JSON has the same content", () => {
  const text = '{"a":[],"b":{ },"c":[1,"x:{,\\""],"d":18446744073709551615}';
  assert.equal(
    indent(text),
    '{\n  "a": [],\n  "b": {},\n  "c": [\n    1,\n    "x:{,\\""\n  ],\n  "d": 18446744073709551615\n}',
  );
  assert.equal(indent("7"), "7");
  assert.equal(indent("}]7"), "\n}\n]7");
  assert.deepEqual(JSON.parse(indent(text)), JSON.parse(text));
});

test("text cannot take many times its size in memory", () => {
  assert.deepEqual(parsed('{"a":[1,{"b":2}]}'), { a: [1, { b: 2 }] });
  const most = 1_000_000;
  // The octets of a message are long too, and take no more than that.
  assert.equal(parsed(`"${"0".repeat(2 * most)}"`).length, 2 * most);
  for (const text of ["[".repeat(most + 1), `${'{"":'.repeat(most + 1)}`, `[0${",0".repeat(most)}]`])
    assert.throws(() => parsed(text), /too many values/);
  assert.equal(parsed(`[0${",0".repeat(most - 1)}]`).length, most);
  const keys = Array.from({ length: 5000 }, (_, at) => `"${at}":0`);
  assert.equal(members(`{${keys.join()}}`).size, 1000);
});
