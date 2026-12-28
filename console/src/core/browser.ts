import type { Transport } from "./client.ts";

/** The core in a worker of this page. docs/browser.md says how it gets next to the console. */
export async function browserCore(): Promise<Transport> {
  // It is built from Rust and not a part of this bundle.
  const address = new URL("core/core.js", import.meta.url).href;
  let loaded: { Core: new () => Omit<Transport, "place"> };
  try {
    loaded = await import(address);
  } catch {
    throw new Error("The core could not be loaded. This console may have been built without it, or you are offline.");
  }
  return Object.assign(new loaded.Core(), { place: "in this browser" });
}
