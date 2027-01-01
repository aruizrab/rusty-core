// Starts a program of the core from its packed file, which is much smaller than what most servers
// make of the plain one. If it cannot be fetched, unpacked or instantiated, the plain file is loaded.

/**
 * @param {(options?: object) => Promise<object>} init Of the JavaScript that wasm-bindgen made.
 * @param {string} name The plain file of the program.
 */
export async function start(init, name) {
  try {
    return await init({ module_or_path: await unpacked(name) });
  } catch (error) {
    console.warn(`could not start from ${name}.brotli, so loads ${name}:`, error);
    return init();
  }
}

async function unpacked(name) {
  const response = await fetch(new URL(`${name}.brotli`, import.meta.url));
  if (!response.ok) throw new Error(`the server answered ${response.status}`);
  const body = response.body.pipeThrough(await unpacker());
  return new Response(body, { headers: { "Content-Type": "application/wasm" } });
}

async function unpacker() {
  try {
    // Firefox and Safari can do it themselves.
    return new DecompressionStream("brotli");
  } catch {
    const { default: init, Unpacker } = await import("./rusty_core_unpack.js");
    await init();
    const decoder = new Unpacker();
    return new TransformStream({
      transform(packed, controller) {
        const octets = decoder.push(packed);
        if (octets.length > 0) controller.enqueue(octets);
      },
      flush() {
        decoder.finish();
      },
    });
  }
}
