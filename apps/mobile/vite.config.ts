import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Builds the iOS web bundle into dist/ (capacitor.config.ts webDir). Capacitor serves it from
// capacitor://localhost/, so relative asset URLs are used.
export default defineConfig({
  plugins: [react()],
  base: "./",
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  test: {
    environment: "node",
  },
});
