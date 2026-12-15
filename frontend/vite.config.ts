import { defineConfig } from "vitest/config";

declare const process: {
  env: Record<string, string | undefined>;
  platform: string;
  arch: string;
};

const version = process.env.npm_package_version;
if (version === undefined) {
  throw new Error("vite must run through the frontend package script to expose its version");
}

export default defineConfig({
  base: "./",
  define: {
    __TRANSLY_BUILD__: JSON.stringify({
      version,
      id: process.env.TRANSLY_BUILD_ID ?? "dev",
      platform: process.env.TRANSLY_BUILD_PLATFORM ?? process.platform,
      arch: process.env.TRANSLY_BUILD_ARCH ?? process.arch,
    }),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "safari15",
  },
  test: {
    environment: "jsdom",
    include: ["tests/**/*.test.ts"],
  },
});
