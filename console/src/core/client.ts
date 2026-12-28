// The control API, whichever way a core is reached. Only the transport knows what kind of core it is.
import type { DescMethodServerStreaming, DescMethodUnary, MessageInitShape, MessageShape } from "@bufbuild/protobuf";
import { create, type DescMessage, fromBinary, toBinary } from "@bufbuild/protobuf";

/** Carries the octets of messages in control.proto to a core and back. */
export interface Transport {
  /** Where the core is, to follow "a core". */
  readonly place: string;
  call(method: string, request: Uint8Array): Promise<Uint8Array>;
  /** The answers of a method that has more than one. It ends with the signal, or when nothing more can come. */
  stream(method: string, request: Uint8Array, options: { signal: AbortSignal }): AsyncIterable<Uint8Array>;
  close(): void;
}

export class Client {
  readonly #transport: Transport;

  constructor(transport: Transport) {
    this.#transport = transport;
  }

  async call<I extends DescMessage, O extends DescMessage>(
    method: DescMethodUnary<I, O>,
    request: MessageInitShape<I>,
  ): Promise<MessageShape<O>> {
    const octets = toBinary(method.input, create(method.input, request));
    return fromBinary(method.output, await this.#transport.call(method.name, octets));
  }

  /** The answers as octets, because another worker reads them. */
  stream<I extends DescMessage, O extends DescMessage>(
    method: DescMethodServerStreaming<I, O>,
    request: MessageInitShape<I>,
    signal: AbortSignal,
  ): AsyncIterable<Uint8Array> {
    return this.#transport.stream(method.name, toBinary(method.input, create(method.input, request)), { signal });
  }

  close(): void {
    this.#transport.close();
  }
}
