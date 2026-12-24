// The user's hand edits and the page's connection, fed by a fake WebSocket (no robind): FIXTURE data, real built page.
// Checks the "Board WebSocket" contract in docs/PROTOCOL.md, exits 1 on a failure.
//   node build.mjs && node test/edit-fixture.mjs
import http from 'node:http';
import { readFileSync, existsSync } from 'node:fs';
import { join, resolve, dirname, extname } from 'node:path';
import { chromium } from 'playwright-core';

const dist = resolve(dirname(new URL(import.meta.url).pathname), '../dist');
let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail && !ok ? `  ${detail}` : ''}`);
};
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2' };
const server = http.createServer((req, res) => {
  const f = join(dist, decodeURIComponent(req.url.split('?')[0].replace(/^\/x\//, '/')));
  const file = f.endsWith('/') ? join(f, 'index.html') : f;
  if (!file.startsWith(dist) || !existsSync(file)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[extname(file)] ?? 'application/octet-stream' });
  res.end(readFileSync(file));
}).listen(0, '127.0.0.1');
await new Promise((r) => server.on('listening', r));
const chrome = process.env.CHROME ?? `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1259/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
const browser = await chromium.launch({ executablePath: chrome, headless: true });

const graph = {
  title: 'Shop',
  groups: [{ id: 'be', label: 'Backend' }],
  nodes: [
    { id: 'web', label: 'Web App', kind: 'box' }, { id: 'api', label: 'API', kind: 'box', group: 'be' },
    { id: 'db', label: 'Database', kind: 'store', group: 'be' }, { id: 'mail', label: 'Mail', kind: 'box' },
  ],
  edges: [{ from: 'web', to: 'api', label: 'calls' }, { from: 'api', to: 'db' }, { from: 'db', to: 'mail' }],
};
let page, feed, sent, rev;
/** A fresh page showing `graph`. */
async function open() {
  await page?.close();
  page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await page.addInitScript(() => {
    window.__sent = [];
    window.WebSocket = class {
      static OPEN = 1;
      constructor() { this.readyState = 1; window.__ws = this; setTimeout(() => this.onopen?.(), 0); }
      send(m) { window.__sent.push(JSON.parse(m)); }
    };
  });
  await page.goto(`http://127.0.0.1:${server.address().port}/x/`);
  await page.waitForFunction(() => window.__ws && window.__robinCheck);
  rev = 0;
  feed = (g) => page.evaluate((o) => window.__ws.onmessage({ data: JSON.stringify(o) }), { type: 'graph', rev: ++rev, graph: g });
  sent = (type) => page.evaluate((t) => window.__sent.filter((m) => m.type === t), type);
  await feed(graph);
  await settle();
}
const drawn = (r, ms = 3000) => page.waitForFunction((n) => window.__sent.some((m) => m.type === 'drawn' && m.rev === n), r, { timeout: ms, polling: 50 }).then(() => true, () => false);
const settle = async () => { await drawn(rev); await page.waitForTimeout(600); };
/** The elements of the last scene the page sent. */
const scene = async () => { await page.waitForTimeout(1000); return JSON.parse((await sent('scene')).at(-1).data).elements; };
const middle = async (id) => { const b = await page.evaluate((i) => window.__robinScreenBox(i), id); return [b.x + b.w / 2, b.y + b.h / 2]; };
const retype = async (id, text) => {
  await page.mouse.dblclick(...(await middle(id)));
  await page.keyboard.press('Meta+A');
  await page.keyboard.type(text);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(600);
};
const edits = async () => JSON.stringify(await sent('edit'));

await open();
await page.mouse.click(...(await middle('rb-e-db--mail')));
await page.keyboard.press('Delete');
await page.waitForTimeout(600);
check('a deleted arrow is sent with its ends', (await edits()) === '[{"type":"edit","from":"db","to":"mail","deleted":true}]', await edits());
await feed(graph); // on its way before robind knew
await settle();
check('a redraw does not bring it back', (await page.evaluate(() => window.__robinCheck().arrows)) === 2);
await retype('rb-et-web--api', 'asks');
check('an arrow label edit is sent', (await sent('edit')).some((e) => e.from === 'web' && e.to === 'api' && e.label === 'asks'), await edits());
await retype('rb-title', 'Store');
check('a title edit is sent', (await sent('edit')).some((e) => e.title === true && e.label === 'Store'), await edits());

const arrows = () => page.evaluate(() => window.__robinCheck().arrows);
const without = { ...graph, edges: graph.edges.slice(0, 2) };
await open();
await page.mouse.click(...(await middle('rb-e-db--mail')));
await page.keyboard.press('Delete');
await page.waitForTimeout(600);
await feed(without);
await settle();
await page.keyboard.press('Meta+Z');
await page.waitForTimeout(600);
check('an undone arrow deletion is sent', (await sent('edit')).at(-1)?.deleted === false && (await arrows()) === 3, await edits());
await feed(without); // on its way before robind knew
await settle();
await page.evaluate(() => { window.__sent = []; window.__ws.onopen(); });
check('and sent again until robind has it', (await edits()) === '[{"type":"edit","from":"db","to":"mail","deleted":false}]', await edits());
await feed(graph);
await settle();
await page.evaluate(() => { window.__sent = []; window.__ws.onopen(); });
check('and the arrow stays', (await arrows()) === 3 && (await edits()) === '[]', await edits());

await open();
await page.mouse.click(...(await middle('rb-n-mail')));
await page.keyboard.press('Escape');
await page.mouse.click(...(await middle('rb-n-mail')));
await page.keyboard.press('Delete');
await page.waitForTimeout(600);
await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointerdown')));
await feed({ ...without, nodes: graph.nodes.filter((n) => n.id !== 'mail') });
await feed(graph);
await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointerup')));
await settle();
check('a deletion confirmed by a graph that was not drawn no longer hides the shape', (await page.evaluate(() => window.__robinCheck().shapes)) === 4);

await open();
const [mx, my] = await middle('rb-n-mail');
await page.mouse.move(mx, my + 20);
await page.mouse.down();
await page.mouse.move(mx, my + 80, { steps: 4 });
await page.evaluate(() => window.dispatchEvent(new Event('blur')));
await page.waitForTimeout(100);
await page.mouse.move(mx, my + 260, { steps: 8 });
await feed(graph);
const early = await drawn(rev, 700);
await page.mouse.up();
await page.waitForTimeout(100);
const dropped = (await sent('edit')).at(-1);
await settle();
const put = (await scene()).find((e) => e.id === 'rb-n-mail');
check('a drag that goes on after the window lost focus is kept to its end', !early && dropped?.y === Math.round(put.y) && Math.abs((await middle('rb-n-mail'))[1] - (my + 240)) < 5, JSON.stringify([early, my, await middle('rb-n-mail'), await sent('edit')]));

await open();
await page.evaluate(() => { window.dispatchEvent(new PointerEvent('pointerdown')); window.dispatchEvent(new Event('blur')); });
await feed(graph);
check('a press that ends in another app does not stop the drawing', await drawn(rev));

await open();
await retype('rb-n-mail', 'x'.repeat(60));
check('a label is cut as robind cuts it', (await sent('edit')).at(-1)?.label === 'x'.repeat(48), await edits());
await feed({ ...graph, nodes: graph.nodes.map((n) => (n.id === 'mail' ? { ...n, label: 'x'.repeat(48) } : n)) });
await settle();
await feed(graph);
await settle();
check('a confirmed edit no longer hides later changes', (await page.evaluate(() => window.__robinCheck().labels)).some(([id, l]) => id === 'mail' && l === 'Mail'));

await open();
const db = (await scene()).find((e) => e.id === 'rb-n-db');
await feed({ ...graph, nodes: graph.nodes.map((n) => (n.id === 'web' ? { ...n, pin: [db.x + 10, db.y + 10] } : n)) });
await settle();
const under = await page.evaluate(() => window.__robinCheck().overlaps);
check('a shape under a moved one makes room', !under.some((p) => p.every((id) => id.startsWith('rb-n-'))), JSON.stringify(under));

await open();
await page.mouse.move(...(await middle('rb-n-api')));
await feed({ ...graph, nodes: [{ id: 'first', label: 'Something new in front', kind: 'box' }, ...graph.nodes], edges: [{ from: 'first', to: 'web' }, ...graph.edges] });
await page.waitForFunction(() => window.__robinCheck().shapes === 5, null, { polling: 5 });
await page.mouse.down();
await page.waitForTimeout(600);
await page.mouse.up();
await page.waitForTimeout(200);
check('a press while Robin moves shapes pins none', (await edits()) === '[]', await edits());

await open();
await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointerdown')));
await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointercancel')));
await feed(graph);
check('a cancelled press does not stop the drawing', await drawn(rev));
await page.evaluate(() => {
  Object.defineProperty(document, 'hidden', { get: () => true });
  window.requestAnimationFrame = () => 0;
});
await feed(graph);
check('a hidden page still draws', await drawn(rev));

await open();
const g = await page.evaluate(() => window.__robinScreenBox('rb-g-be'));
await page.mouse.click(300, 820);
await page.keyboard.press('r');
await page.mouse.move(g.x + 5, g.y + g.h - 20);
await page.mouse.down();
await page.mouse.move(g.x + 60, g.y + g.h - 5, { steps: 5 });
await page.mouse.up();
await feed(graph);
await settle();
const order = (await scene()).map((e) => e.id);
const mine = order.findIndex((id) => !id.startsWith('rb-'));
check('what the user drew stays in front of a group', mine > order.indexOf('rb-g-be'), order.join());

await open();
await feed({ title: 'Checkout Service', groups: [], nodes: [], edges: [] });
await settle();
const alone = (await scene()).filter((e) => !e.isDeleted).map((e) => e.text);
const at = await page.evaluate(() => window.__robinScreenBox('rb-title'));
check('a title with nothing under it yet is drawn, in view', alone.join() === 'Checkout Service' && at?.w > 0 && at.x > 0 && at.x + at.w < 1440 && at.y > 0 && at.y < 900, JSON.stringify([alone, at]));

await open();
await page.evaluate(() => { window.__ws.readyState = 3; window.__sent = []; });
await page.mouse.click(...(await middle('rb-n-mail')));
await page.keyboard.press('Escape');
await page.mouse.click(...(await middle('rb-n-mail')));
await page.keyboard.press('Delete');
await page.waitForTimeout(1200);
await page.evaluate(() => { window.__ws.readyState = 1; window.__ws.onopen(); });
await page.waitForTimeout(1200);
check('an edit and the scene made offline are sent on connecting again', (await edits()) === '[{"type":"edit","id":"mail","deleted":true}]' && (await sent('scene')).length === 1, await edits());

await browser.close();
server.close();
process.exit(failed ? 1 : 0);
