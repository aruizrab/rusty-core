import assert from "node:assert/strict";
import { test } from "node:test";
import { create, fromBinary, toBinary } from "@bufbuild/protobuf";
import { ControlService, CreateRunRequestSchema } from "./generated/rusty_core/control/v1alpha1/control_pb.js";

test("a message survives its octets", () => {
  const scenario = "seed: 1\nname: größer\n";
  const octets = toBinary(CreateRunRequestSchema, create(CreateRunRequestSchema, { scenario }));
  assert.equal(fromBinary(CreateRunRequestSchema, octets).scenario, scenario);
});

test("only events are a stream, as ADR 18 says", () => {
  const streams = ControlService.methods.filter((method) => method.methodKind !== "unary");
  assert.deepEqual(
    streams.map((method) => [method.name, method.methodKind]),
    [
      ["StreamEvents", "server_streaming"],
      ["StreamLabeledEvents", "server_streaming"],
    ],
  );
});
