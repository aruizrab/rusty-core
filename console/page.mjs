// What the page is made of, for esbuild. Everything that a browser loads is an entry point here,
// so that check-html.mjs sees it too.
export const page = {
  absWorkingDir: import.meta.dirname,
  entryPoints: [
    { in: "src/index.html", out: "index" },
    { in: "src/main.tsx", out: "main" },
    { in: "src/main.css", out: "main" },
    { in: "../docs/style/mark.svg", out: "mark" },
  ],
  loader: { ".html": "copy", ".svg": "copy" },
  outdir: "dist",
  bundle: true,
  format: "esm",
  target: "es2024",
};
