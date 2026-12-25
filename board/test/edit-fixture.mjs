// The user's hand edits and the page's connection, fed by a fake WebSocket (no robind): FIXTURE data, real built page.
// Reloads and a second tab run on a small server that keeps the last scene and passes scenes on, as robind does.
// Checks the "Board WebSocket" contract in docs/PROTOCOL.md, exits 1 on a failure.
//   node build.mjs && node test/edit-fixture.mjs
import http from 'node:http';
import { readFileSync, existsSync } from 'node:fs';
import { join, resolve, dirname, extname } from 'node:path';
import { chromium } from 'playwright-core';
import utils from 'playwright-core/lib/utilsBundle';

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
      constructor() { this.readyState = 1; window.__ws = this; setTimeout(window.__connect, 0); }
      send(m) { window.__sent.push(JSON.parse(m)); }
    };
    // robind's scene comes first.
    window.__connect = () => { window.__ws.onopen(); window.__ws.onmessage({ data: '{"type":"scene","data":null}' }); };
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
await page.evaluate(() => { window.__sent = []; window.__connect(); });
check('and sent again until robind has it', (await edits()) === '[{"type":"edit","from":"db","to":"mail","deleted":false}]', await edits());
await feed(graph);
await settle();
await page.evaluate(() => { window.__sent = []; window.__connect(); });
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
await page.evaluate(() => { window.__ws.readyState = 1; window.__connect(); });
await page.waitForTimeout(1200);
check('an edit and the scene made offline are sent on connecting again', (await edits()) === '[{"type":"edit","id":"mail","deleted":true}]' && (await sent('scene')).length === 1, await edits());

const pick = async (id) => {
  await page.mouse.click(...(await middle(id)));
  await page.waitForTimeout(300);
};
const press = async (key) => { await page.keyboard.press(key); await page.waitForTimeout(600); };
const check4 = () => page.evaluate(() => { const c = window.__robinCheck(); return [c.shapes, c.arrows].join(); });
const shows = (id) => page.evaluate((i) => Boolean(window.__robinScreenBox(i)), id);
const last = async () => JSON.stringify((await sent('edit')).at(-1));
const again = async () => { await page.evaluate(() => { window.__sent = []; window.__connect(); }); return edits(); };

await open();
await pick('rb-n-mail');
await press('Delete');
await feed({ ...without, nodes: graph.nodes.filter((n) => n.id !== 'mail') });
await settle();
await press('Meta+Z');
check('an undone deletion of a shape is sent', (await last()) === '{"type":"edit","id":"mail","deleted":false}', await edits());
await feed({ ...without, nodes: graph.nodes.filter((n) => n.id !== 'mail') }); // on its way before robind knew
await settle();
check('and sent again until robind has it, once', (await again()) === '[{"type":"edit","id":"mail","deleted":false}]', await edits());
await feed(graph);
await settle();
check('and the shape and its arrow stay', (await check4()) === '4,3' && (await again()) === '[]', await check4());

await open();
const x0 = (await scene()).find((e) => e.id === 'rb-n-mail').x;
await pick('rb-n-mail');
for (let i = 0; i < 4; i++) await page.keyboard.press('Shift+ArrowRight');
await page.waitForTimeout(600);
const keyed = (await sent('edit')).at(-1);
check('a shape moved with the keys is kept there', keyed?.id === 'mail' && keyed.x > x0 + 10, await edits());
await feed(graph); // on its way before robind knew
await settle();
check('also when Robin draws again', Math.abs((await scene()).find((e) => e.id === 'rb-n-mail').x - keyed.x) < 1);
await open();
const [ux, uy] = await middle('rb-n-mail');
await page.mouse.move(ux, uy + 20);
await page.mouse.down();
await page.mouse.move(ux + 40, uy + 220, { steps: 6 });
await page.mouse.up();
await page.waitForTimeout(600);
await press('Meta+Z');
await feed(graph);
await settle();
check('an undone drag puts the shape back', (await sent('edit')).length === 2 && Math.abs((await middle('rb-n-mail'))[1] - uy) < 3, await edits());

// Robin draws one thing after the other, and the user goes on working on the board.
const more = (n) => ({ ...graph, nodes: [...Array.from({ length: n }, (_, i) => ({ id: `new${i}`, label: `New part ${i}`, kind: 'box' })), ...graph.nodes] });
for (const ms of [0, 100, 200]) {
  const during = async (g, keys) => {
    await feed(g);
    await page.waitForTimeout(ms);
    await page.keyboard.press(keys);
    await settle();
    await page.waitForTimeout(300);
  };
  await open();
  await pick('rb-n-mail');
  await during(more(1), 'Shift+ArrowDown');
  const to = (await sent('edit')).at(-1);
  const stands = (await scene()).find((e) => e.id === 'rb-n-mail');
  check(`a shape moved with the keys ${ms} ms after a change by Robin stays there`, to?.id === 'mail' && to.y !== undefined && Math.abs(stands.y - to.y) < 1, await edits());
  await during(more(2), 'Delete');
  check('and a deletion', (await last()) === '{"type":"edit","id":"mail","deleted":true}' && !(await shows('rb-n-mail')) && (await shows('rb-n-new1')), await edits());
  await during(more(3), 'Meta+Z');
  check('and its undo', (await last()) === '{"type":"edit","id":"mail","deleted":false}' && (await shows('rb-n-mail')) && (await shows('rb-n-new2')), await edits());
}

await open();
const type = async (x, y, text) => {
  await page.mouse.dblclick(x, y);
  await page.keyboard.type(text);
  await page.keyboard.press('Escape');
  await page.waitForTimeout(600);
};
await type(...(await middle('rb-e-db--mail')), 'sends');
check('a label the user gives an arrow is sent', (await edits()) === '[{"type":"edit","from":"db","to":"mail","label":"sends"}]', await edits());
const frameBox = await page.evaluate(() => window.__robinScreenBox('rb-g-be'));
await type(frameBox.x + frameBox.w / 2, frameBox.y + frameBox.h - 12, 'Ours');
await feed({ ...graph, title: 'Store' }); // on its way before robind knew
await settle();
const texts = (await scene()).filter((e) => e.type === 'text' && !e.isDeleted);
/** Excalidraw draws a text in a shape only when the shape names it. */
const seen = (t) => texts.filter((e) => e.text === t && (!e.containerId || bound.get(e.containerId)?.some((b) => b.id === e.id))).length;
const bound = new Map((await scene()).map((e) => [e.id, e.boundElements]));
check('and shows when Robin draws again, as does a text in the frame of a group', seen('sends') === 1 && seen('Ours') === 1 && (await sent('edit')).length === 1, JSON.stringify(texts.map((e) => [e.text, e.containerId])));
await retype('rb-et-db--mail', 'mails');
check('and can be changed again', (await last()) === '{"type":"edit","from":"db","to":"mail","label":"mails"}', await edits());

await open();
await retype('rb-gt-be', 'Servers');
check('a group name edit is sent', (await last()) === '{"type":"edit","group":"be","label":"Servers"}', await edits());
await feed(graph); // on its way before robind knew
await settle();
check('and stays', (await scene()).some((e) => e.id === 'rb-gt-be' && e.text === 'Servers'));
await page.mouse.click(300, 820);
await page.mouse.click(...(await middle('rb-gt-be')));
await press('Delete');
check('a deleted group name is sent', (await last()) === '{"type":"edit","group":"be","label":""}', await edits());
await feed({ ...graph, groups: [{ id: 'be', label: '' }] });
await settle();
check('and nothing is drawn for it', !(await shows('rb-gt-be')) && (await shows('rb-g-be')));
const frameAt = await page.evaluate(() => window.__robinScreenBox('rb-g-be'));
await page.mouse.click(frameAt.x + 6, frameAt.y + frameAt.h - 6);
await press('Delete');
check('a deleted group is sent', (await last()) === '{"type":"edit","group":"be","deleted":true}', await edits());
await page.mouse.click(...(await middle('rb-title')));
await press('Delete');
check('a deleted title is sent', (await last()) === '{"type":"edit","title":true,"deleted":true}', await edits());
await feed(graph); // on its way before robind knew
await settle();
check('a redraw brings neither back', !(await shows('rb-g-be')) && !(await shows('rb-title')) && (await check4()) === '4,3', await check4());
await press('Meta+Z');
check('an undone title deletion is sent', (await last()) === '{"type":"edit","title":true,"deleted":false}', await edits());
await press('Meta+Z');
await press('Meta+Z'); // one of the two is the selection
check('and that of a group', (await last()) === '{"type":"edit","group":"be","deleted":false}', await edits());

await open();
await scene();
await page.evaluate(() => { window.__sent = []; window.__ws.onmessage({ data: '{"type":"save"}' }); });
const saves = () => page.evaluate(() => window.__sent.filter((m) => m.type === 'scene').map((m) => [m.rev, m.asked, JSON.parse(m.data).elements.filter((e) => e.id.startsWith('rb-n-')).length].join()));
check('robind gets the scene at once when it asks for it', (await saves()).join(' ') === '1,true,4', (await saves()).join(' '));
await page.evaluate((g) => {
  window.__sent = [];
  window.__ws.onmessage({ data: JSON.stringify({ type: 'graph', rev: 2, graph: g }) });
  window.__ws.onmessage({ data: '{"type":"save"}' });
}, { ...graph, nodes: [...graph.nodes, { id: 'new', label: 'New', kind: 'box' }] });
rev = 2;
await settle();
check('and with what is still being drawn', (await saves())[0] === '2,true,5', (await saves()).join(' '));

// The connection of a real browser, to a server that keeps the newest scene.
let room;
const robind = new utils.wsServer({ server });
robind.on('connection', (ws) => {
  const r = room;
  r.pages.add(ws);
  ws.on('close', () => r.pages.delete(ws));
  ws.on('message', (d) => {
    const m = JSON.parse(d);
    if (m.type !== 'scene') return;
    r.scene = String(d);
    r.got.push(m);
    for (const p of r.pages) if (p !== ws) p.send(r.scene);
  });
  ws.send(r.scene);
  ws.send(JSON.stringify({ type: 'graph', rev: r.rev, graph: r.graph }));
});
const visit = async () => {
  const p = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  await p.goto(`http://127.0.0.1:${server.address().port}/x/`);
  await p.waitForFunction(() => window.__robinCheck?.().shapes === 4);
  return p;
};
const until = async (ok) => { for (let i = 0; i < 100 && !ok(); i++) await new Promise((r) => setTimeout(r, 100)); return ok(); };
const added = (m) => JSON.parse(m.data).elements.filter((e) => !e.id.startsWith('rb-'));
const box = async (p, x, y) => {
  await p.mouse.click(300, 820);
  await p.keyboard.press('r');
  await p.mouse.move(x, y);
  await p.mouse.down();
  await p.mouse.move(x + 80, y + 50, { steps: 4 });
  await p.mouse.up();
};
const onPage = (p, id) => p.evaluate((i) => Boolean(window.__robinScreenBox(i)), id);
await page.close();
room = { scene: '{"type":"scene","data":null}', got: [], pages: new Set(), rev: 1, graph };
page = await visit();
await box(page, 300, 650);
await until(() => room.got.some((m) => added(m).length === 1));
const own = added(room.got.at(-1))[0];
// A picture, as another tab adds it.
const dot = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';
const withPicture = JSON.parse(room.got.at(-1).data);
withPicture.elements.push({ ...own, id: 'picture', type: 'image', index: undefined, x: own.x + 120, fileId: 'dot', status: 'saved', scale: [1, 1], crop: null, roundness: null });
withPicture.files = { dot: { id: 'dot', mimeType: 'image/png', dataURL: dot, created: 1 } };
for (const p of room.pages) p.send(JSON.stringify({ type: 'scene', rev: 1, data: JSON.stringify(withPicture) }));
await until(() => added(room.got.at(-1)).length === 2);
room.got = [];
await page.reload();
await page.waitForFunction(() => window.__robinCheck?.().shapes === 4);
await until(() => room.got.length);
await page.waitForTimeout(1500);
const back = room.got.map((m) => added(m).map((e) => e.id).sort().join());
check('a reload brings back what the user drew', back.length > 0 && back.every((b) => b === [own.id, 'picture'].sort().join()) && (await onPage(page, own.id)), JSON.stringify(back));
check('with the pictures', JSON.parse(room.got.at(-1).data).files.dot?.dataURL === dot);

const second = await visit();
await second.waitForFunction((id) => window.__robinScreenBox(id), own.id);
await box(second, 600, 650);
await until(() => added(room.got.at(-1)).length === 3);
const other = added(room.got.at(-1)).find((e) => ![own.id, 'picture'].includes(e.id)).id;
await page.waitForFunction((id) => window.__robinScreenBox(id), other);
const [px, py] = await page.evaluate((i) => { const b = window.__robinScreenBox(i); return [b.x + 1, b.y + b.h / 2]; }, own.id);
await page.mouse.click(px, py);
await page.keyboard.press('Delete');
const left = await second.waitForFunction((id) => !window.__robinScreenBox(id), own.id, { timeout: 8000 }).then(() => true, () => false);
check('two tabs show the same, also what one of them deletes', left && (await onPage(page, other)) && (await onPage(second, other)));
await page.keyboard.press('Meta+Z');
const undone = await second.waitForFunction((id) => window.__robinScreenBox(id), own.id, { timeout: 8000 }).then(() => true, () => false);
await page.waitForTimeout(3000);
const count = room.got.length;
await page.waitForTimeout(2500);
check('an undo too, and then they are quiet', undone && room.got.length === count, `${undone} ${count} ${room.got.length}`);
// A late scene from another tab that still has the box where it was before.
const late = JSON.parse(room.got.at(-1).data);
const moved = late.elements.find((e) => e.id === other);
Object.assign(moved, { x: moved.x - 60, version: moved.version - 1, versionNonce: 0 });
const x = await page.evaluate((i) => window.__robinScreenBox(i).x, other);
for (const p of room.pages) p.send(JSON.stringify({ type: 'scene', rev: 1, data: JSON.stringify(late) }));
await page.waitForTimeout(500);
check('an older scene does not move anything back', (await page.evaluate((i) => window.__robinScreenBox(i).x, other)) === x);

// Text that is typed in one tab while Robin draws in both.
await page.mouse.click(300, 820);
await page.keyboard.press('t');
await page.mouse.click(900, 780);
await page.keyboard.type('Note');
await page.keyboard.press('Escape');
const noteIn = (m) => added(m).find((e) => e.text?.startsWith('Note'));
await until(() => noteIn(room.got.at(-1)));
const note = noteIn(room.got.at(-1)).id;
await second.waitForFunction((id) => window.__robinScreenBox(id), note);
await page.waitForTimeout(1500);
const noteAt = await page.evaluate((i) => { const b = window.__robinScreenBox(i); return [b.x + b.w / 2, b.y + b.h / 2]; }, note);
await page.mouse.dblclick(...noteAt);
await page.keyboard.press('End');
await page.keyboard.type('s');
for (let i = 1; i <= 12; i++) {
  Object.assign(room, { rev: room.rev + 1, graph: more(i % 6) });
  for (const p of room.pages) p.send(JSON.stringify({ type: 'graph', rev: room.rev, graph: room.graph }));
  await page.waitForTimeout(400);
}
await page.keyboard.press('Escape');
await page.waitForTimeout(3000);
check('text typed in one tab while Robin draws in two is kept', noteIn(JSON.parse(room.scene))?.text === 'Notes', noteIn(JSON.parse(room.scene))?.text);
await second.close();
Object.assign(room, { rev: room.rev + 1, graph });
for (const p of room.pages) p.send(JSON.stringify({ type: 'graph', rev: room.rev, graph }));
await page.waitForFunction(() => window.__robinCheck().shapes === 4);
await page.waitForTimeout(600);

await box(page, 800, 650);
await page.mouse.dblclick(1100, 760);
await page.keyboard.type('Not ready');
room.got = [];
await page.goto('about:blank');
await until(() => room.got.length);
await page.waitForTimeout(300);
const closing = room.got.length ? added(room.got.at(-1)) : [];
check('a closed tab leaves its last changes', closing.length === 6 && closing.some((e) => e.text === 'Not ready'), JSON.stringify(closing.map((e) => e.type)));

await browser.close();
robind.close();
server.close();
process.exit(failed ? 1 : 0);
