import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

export default defineConfig({
  plugins: [svelte()],
  // The Tauri webview loads files from disk: relative asset URLs, nothing fetched from the web.
  base: "./",
  build: { target: "es2022", assetsInlineLimit: 0 },
  test: {
    environment: "node",
    include: ["src/**/*.test.ts"],
  },
});
