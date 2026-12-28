// What the page is made of, for esbuild. Everything that a browser loads is an entry point here,
// so that check-html.mjs sees it too.
export const page = {
  absWorkingDir: import.meta.dirname,
  entryPoints: [
    { in: "src/index.html", out: "index" },
    { in: "src/main.tsx", out: "main" },
    { in: "src/run/worker.ts", out: "worker" },
    { in: "src/main.css", out: "main" },
    // For other pages that show only the network of a run.
    { in: "src/network.tsx", out: "network" },
    { in: "src/canvas/canvas.css", out: "network" },
    { in: "../docs/style/mark.svg", out: "mark" },
    { in: "example/events.parquet", out: "example/events" },
    { in: "example/manifest.json", out: "example/manifest" },
    ...["moving-phones", "faults", "slices", "misbehaving-phones", "one-ping"].map((name) => ({
      in: `../scenarios/${name}.yaml`,
      out: `scenarios/${name}`,
    })),
  ],
  loader: { ".html": "copy", ".svg": "copy", ".parquet": "copy", ".json": "copy", ".yaml": "copy" },
  outdir: "dist",
  bundle: true,
  format: "esm",
  target: "es2024",
};
