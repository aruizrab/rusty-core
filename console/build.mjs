// Builds the console to static files in dist/, with addresses relative to the page.
// With --serve, it serves them on this machine and builds again after each change.
import { readFile, rm, writeFile } from "node:fs/promises";
import { context } from "esbuild";
import { licenses } from "./licenses.mjs";
import { page } from "./page.mjs";

process.chdir(import.meta.dirname);
const serve = process.argv.includes("--serve");

await rm(page.outdir, { recursive: true, force: true });
const build = await context({ ...page, minify: !serve, sourcemap: true, metafile: true, logLevel: "info" });

if (serve) {
  await build.watch();
  await build.serve({ host: "127.0.0.1", port: 8123, servedir: page.outdir });
} else {
  const { metafile } = await build.rebuild();
  // Only what is in the page counts, not what esbuild read and left out.
  const files = Object.values(metafile.outputs).flatMap(({ inputs }) =>
    Object.keys(inputs).filter((file) => inputs[file].bytesInOutput > 0),
  );
  const text = await licenses(new Set(files), await readFile("../LICENSE", "utf8"));
  await writeFile(`${page.outdir}/licenses.txt`, text);
  await build.dispose();
}
