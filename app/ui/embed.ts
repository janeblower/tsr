// Packs what the server embeds and sends as it is: the page that Vite has made, and the decoders of sound.
// Not with Brotli: browsers take that only over HTTPS.
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { gzipSync } from "node:zlib";

/** What the policy of the page names, so that no script runs that got in later. */
export const hashes = (page: string): string =>
  Array.from(page.matchAll(/<script[^>]*>(.*?)<\/script>/gs), ([, script]) => {
    // The browser takes the hash after it has done so.
    const text = script.replace(/\r\n/g, "\n");
    return `'sha256-${createHash("sha256").update(text).digest("base64")}'`;
  }).join(" ");

function main(): void {
  const from = import.meta.dirname;
  const to = join(from, "dist");
  for (const path of ["dist/index.html", "../sound/ac3.wasm", "../sound/dts.wasm"]) {
    const name = path.slice(path.lastIndexOf("/") + 1);
    writeFileSync(join(to, `${name}.gz`), gzipSync(readFileSync(join(from, path)), { level: 9 }));
  }
  writeFileSync(join(to, "scripts.txt"), hashes(readFileSync(join(to, "index.html"), "utf8")));
}

if (import.meta.main) {
  main();
}
