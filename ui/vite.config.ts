import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

export default defineConfig({
  plugins: [svelte()],
  // The Tauri webview loads files from disk: relative asset URLs, nothing fetched from the web.
  base: "./",
  build: { target: "es2022", assetsInlineLimit: 0 },
  // Component tests mount Svelte in jsdom: use its browser build, not the server one.
  resolve: process.env.VITEST ? { conditions: ["browser"] } : undefined,
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
