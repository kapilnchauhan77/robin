// Renders a graph JSON with the built board page (no robind) and saves a screenshot. For layout work.
//   node board/test/preview.mjs graph.json out.png
import http from 'node:http';
import { readFileSync, existsSync } from 'node:fs';
import { join, resolve, dirname, extname } from 'node:path';
import { chromium } from 'playwright-core';

const [graphFile, out = 'preview.png'] = process.argv.slice(2);
const dist = resolve(dirname(new URL(import.meta.url).pathname), '../dist');
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2' };
const server = http.createServer((req, res) => {
  const f = join(dist, decodeURIComponent(req.url.split('?')[0].replace(/^\/x\//, '/')) || 'index.html');
  const file = f.endsWith('/') ? join(f, 'index.html') : f;
  if (!file.startsWith(dist) || !existsSync(file)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[extname(file)] ?? 'application/octet-stream' });
  res.end(readFileSync(file));
}).listen(0, '127.0.0.1');
await new Promise((r) => server.on('listening', r));
const chrome = `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1259/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
const browser = await chromium.launch({ executablePath: chrome, headless: true });
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
await page.goto(`http://127.0.0.1:${server.address().port}/x/`);
await page.waitForFunction(() => window.__robinShow);
await page.waitForTimeout(800);
await page.evaluate((g) => window.__robinShow(g), JSON.parse(readFileSync(graphFile, 'utf8')));
await page.waitForTimeout(1500);
await page.screenshot({ path: out });
console.log(JSON.stringify(await page.evaluate(() => window.__robinCheck())));
await browser.close();
server.close();
