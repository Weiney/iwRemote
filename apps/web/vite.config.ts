import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

export default defineConfig({
  plugins: [react()],
  base: "./",
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "jsdom",
    environmentOptions: { jsdom: { url: "https://remote.example.com/" } },
    setupFiles: ["./test/setup.ts"],
    css: false,
  },
});
