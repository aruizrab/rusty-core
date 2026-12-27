// Builds the console to static files in dist/, with addresses relative to the page.
// With --serve, it serves them on this machine and builds again after each change.
import { cp, rm } from "node:fs/promises";
import { context } from "esbuild";

const serve = process.argv.includes("--serve");
const out = "dist";

await rm(out, { recursive: true, force: true });
await cp("src/index.html", `${out}/index.html`);
await cp("../docs/style/mark.svg", `${out}/mark.svg`);

const build = await context({
  entryPoints: ["src/main.tsx", "src/main.css"],
  outdir: out,
  bundle: true,
  format: "esm",
  target: "es2024",
  minify: !serve,
  sourcemap: true,
  logLevel: "info",
});

if (serve) {
  await build.watch();
  await build.serve({ host: "127.0.0.1", port: 8123, servedir: out });
} else {
  await build.rebuild();
  await build.dispose();
}
