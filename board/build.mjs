// Bundles the board page into dist/: index.html, env.js, main.js (+ chunks), main.css, fonts/.
import { build } from 'esbuild';
import { cpSync, mkdirSync, rmSync } from 'node:fs';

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
  logLevel: 'warning',
});
cpSync('index.html', 'dist/index.html');
cpSync('src/env.js', 'dist/env.js');
cpSync('node_modules/@excalidraw/excalidraw/dist/prod/fonts', 'dist/fonts', { recursive: true });
console.log('board: built dist/');
