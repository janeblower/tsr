import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

const server = process.env.TSR_URL ?? "http://127.0.0.1:8090";
const paths = [
  "/api",
  "/torrent",
  "/cache",
  "/viewed",
  "/playlist",
  "/stream",
  "/play",
  "/settings",
  "/manifest.webmanifest",
  "/icon.png",
  "/ac3.wasm",
  "/dts.wasm",
  "/dancers",
];

// One self-contained index.html, embedded into the tsr binary.
export default defineConfig({
  plugins: [solid(), viteSingleFile()],
  // What TV sets of 2021 can read.
  build: {
    target: "es2019",
    // There is nothing to preload, and fields of classes need no helper of Babel.
    modulePreload: { polyfill: false },
    rolldownOptions: {
      transform: { assumptions: { setPublicClassFields: true } },
      // Handlers of our components. Of what a browser has, only `navigator.onLine` is named so, and it is not used.
      output: { minify: { mangleProps: { include: /^on[A-Z]/ } } },
    },
  },
  server: { proxy: Object.fromEntries(paths.map((path) => [path, server])) },
});
