import { readFileSync } from "node:fs";
import tailwindcss from "@tailwindcss/vite";
import { tanstackRouter } from "@tanstack/router-plugin/vite";
import devtools from "solid-devtools/vite";
import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// Single source of truth for the version shown in the footer. Read from
// package.json and inlined at build time, so bumping it there is all that's
// needed. Inlining avoids bundling package.json itself, which would pull the
// whole dependency list into the client bundle.
const { version } = JSON.parse(readFileSync(new URL("package.json", import.meta.url), "utf8"));

export default defineConfig({
  define: {
    APP_VERSION: JSON.stringify(version),
  },
  resolve: {
    alias: {
      clsx: "cn",
      "tailwind-merge": "cn",
    },
  },
  build: {
    minify: "oxc",
  },
  plugins: [
    devtools(),
    tanstackRouter({ autoCodeSplitting: true, target: "solid" }),
    solid(),
    tailwindcss(),
  ],
});
