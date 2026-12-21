// Bundles the plugin for Figma: dist/code.js (main thread) and dist/ui.html (the window, with
// its script inlined, as Figma loads one HTML file). Run with `bun build.mjs`.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

mkdirSync("dist", { recursive: true });
for (const [entry, out] of [["src/code.ts", "dist/code.js"], ["src/ui.ts", "dist/ui.js"]]) {
  const r = await Bun.build({ entrypoints: [entry], target: "browser", format: "iife", minify: false });
  if (!r.success) { console.error(r.logs); process.exit(1); }
  writeFileSync(out, await r.outputs[0].text());
}
const ui = readFileSync("dist/ui.js", "utf8").replace(/<\/script/gi, "<\\/script");
writeFileSync("dist/ui.html", readFileSync("src/ui.html", "utf8").replace("/*UI_SCRIPT*/", () => ui));
console.log("built dist/code.js and dist/ui.html");
