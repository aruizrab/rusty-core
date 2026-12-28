import { ControlService } from "../generated/rusty_core/control/v1alpha1/control_pb.js";
import { Client, type Transport } from "./client.ts";

/** Asks a core of its own whether a scenario can run, without playing it. */
export class Checker {
  readonly #open: () => Promise<Transport>;
  #client: Promise<Client> | undefined;

  constructor(open: () => Promise<Transport>) {
    this.#open = open;
  }

  /** Why the core refuses the scenario, if it does. */
  async check(scenario: string): Promise<string | undefined> {
    this.#client ??= this.#open().then((transport) => new Client(transport));
    const client = await this.#client;
    const { createRun, deleteRun } = ControlService.method;
    try {
      const { run } = await client.call(createRun, { scenario });
      await client.call(deleteRun, { run });
      return undefined;
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }

  close(): void {
    this.#client?.then(
      (client) => client.close(),
      () => {},
    );
    this.#client = undefined;
  }
}
