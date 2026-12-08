// @ts-check
import { defineConfig, fontProviders } from "astro/config";
import sitemap from "@astrojs/sitemap";
import tailwindcss from "@tailwindcss/vite";
import { readFileSync } from "node:fs";

// Resolve once at build time; client previews never read repository files.
const manifest = readFileSync(new URL("../Cargo.toml", import.meta.url), "utf8");
const appVersion = manifest
  .match(/^\[workspace\.package\]\s*\r?\n([\s\S]*?)(?=^\[|$(?![\s\S]))/m)?.[1]
  .match(/^version\s*=\s*"(\d+\.\d+\.\d+)"/m)?.[1];
if (!appVersion) throw new Error("Missing stable workspace.package.version in Cargo.toml");

export default defineConfig({
  // Feeds the canonical URLs and the sitemap. Keep in sync with `site.url`.
  site: "https://muelle.crafter.run",
  // The 404 page must stay out: a sitemap lists canonical, indexable URLs only.
  integrations: [sitemap({ filter: (page) => !page.endsWith("/404") })],
  vite: {
    plugins: [tailwindcss()],
    define: { "import.meta.env.PUBLIC_APP_VERSION": JSON.stringify(appVersion) },
    server: { fs: { allow: [".", "../apps/settings"] } },
  },
  fonts: [
    {
      provider: fontProviders.google(),
      name: "Plus Jakarta Sans",
      cssVariable: "--font-jakarta",
      weights: [400, 500, 600, 700, 800],
      styles: ["normal"],
      subsets: ["latin"],
      display: "swap",
      fallbacks: ["system-ui", "sans-serif"],
    },
    {
      provider: fontProviders.google(),
      name: "JetBrains Mono",
      cssVariable: "--font-jetbrains",
      weights: [400, 500],
      styles: ["normal"],
      subsets: ["latin"],
      display: "swap",
      fallbacks: ["ui-monospace", "monospace"],
    },
  ],
});
