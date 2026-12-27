// Builds the console to static files in dist/, with addresses relative to the page.
// With --serve, it serves them on this machine and builds again after each change.
import { rm } from "node:fs/promises";
import { context } from "esbuild";
import { page } from "./page.mjs";

process.chdir(import.meta.dirname);
const serve = process.argv.includes("--serve");

await rm(page.outdir, { recursive: true, force: true });
const build = await context({ ...page, minify: !serve, sourcemap: true, logLevel: "info" });

if (serve) {
  await build.watch();
  await build.serve({ host: "127.0.0.1", port: 8123, servedir: page.outdir });
} else {
  await build.rebuild();
  await build.dispose();
}
