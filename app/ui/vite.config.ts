import solid from "@solidjs/vite-plugin";
import { defineConfig } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

const server = process.env.TSR_URL ?? "http://127.0.0.1:8090";
const paths = ["/api", "/torrent", "/cache", "/viewed", "/playlist", "/stream", "/play", "/settings", "/manifest.webmanifest", "/icon.png"];

// One self-contained index.html, embedded into the tsr binary.
export default defineConfig({
  plugins: [solid(), viteSingleFile()],
  // What TV sets of 2021 can read.
  build: { target: "es2019" },
  server: { proxy: Object.fromEntries(paths.map((path) => [path, server])) },
});
