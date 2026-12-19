// Bundles the board page into dist/: index.html, env.js, main.js (+ chunks), main.css, fonts/.
import { build } from 'esbuild';
import { cpSync, mkdirSync, readFileSync, rmSync } from 'node:fs';

// Excalidraw lists a public CDN after the local copy of every font, and the browser fetches both. The board serves
// all fonts itself, so the CDN entry is cut out at build time: the page makes no request to any other host.
const FALLBACK = /(\w+)\.push\(new URL\((\w+),(\w+)\.ASSETS_FALLBACK_URL\)\),/;
const localFontsOnly = {
  name: 'local-fonts-only',
  setup(b) {
    b.onLoad({ filter: /@excalidraw[\\/]excalidraw[\\/]dist[\\/]prod[\\/].*\.js$/ }, (args) => {
      const src = readFileSync(args.path, 'utf8');
      if (!src.includes('ASSETS_FALLBACK_URL)')) return undefined;
      const out = src.replace(FALLBACK, '');
      if (out === src) throw new Error('board build: Excalidraw font fallback not found; update build.mjs');
      return { contents: out, loader: 'js' };
    });
  },
};

rmSync('dist', { recursive: true, force: true });
mkdirSync('dist', { recursive: true });
await build({
  entryPoints: { main: 'src/main.jsx' },
  bundle: true,
  splitting: true,
  format: 'esm',
  outdir: 'dist',
  minify: true,
  jsx: 'automatic',
  define: { 'process.env.NODE_ENV': '"production"', 'import.meta.env.MODE': '"production"', 'import.meta.env.DEV': 'false', 'import.meta.env.PROD': 'true' },
  conditions: ['production'],
  loader: { '.woff2': 'file' },
  plugins: [localFontsOnly],
  logLevel: 'warning',
});
cpSync('index.html', 'dist/index.html');
cpSync('src/env.js', 'dist/env.js');
cpSync('node_modules/@excalidraw/excalidraw/dist/prod/fonts', 'dist/fonts', { recursive: true });
console.log('board: built dist/');
