import { defineConfig } from 'astro/config';

export default defineConfig({
  // Set SITE to the real address when building, for the canonical link and the share picture.
  site: process.env.SITE,
  build: { inlineStylesheets: 'always' },
  devToolbar: { enabled: false },
  // Code stays black and white, like the rest.
  markdown: { syntaxHighlight: false },
});
