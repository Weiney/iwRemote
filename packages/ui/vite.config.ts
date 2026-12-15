import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// `pnpm --filter @iwr/ui dev` serves src/dev/main.tsx with the mock adapter (no server needed).
export default defineConfig({
  plugins: [react()],
  test: {
    environment: "jsdom",
    setupFiles: ["./test/setup.ts"],
    css: false,
  },
});
