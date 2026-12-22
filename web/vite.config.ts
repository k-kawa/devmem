import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { viteSingleFile } from "vite-plugin-singlefile";

// The dashboard ships inside the devmem binary as one self-contained HTML
// file (build.rs embeds it), so JS and CSS are inlined.
export default defineConfig({
  plugins: [react(), viteSingleFile()],
  build: {
    outDir: process.env.DEVMEM_WEB_OUT ?? "dist",
    emptyOutDir: true,
  },
  server: {
    // `npm run dev` against a running `devmem stats` (default port).
    proxy: { "/api": "http://127.0.0.1:8787" },
  },
});
