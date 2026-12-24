// The lesson board's callout and code panel, fed by a fake WebSocket (no robind): FIXTURE data, real built page.
// Checks the contract in docs/PROTOCOL.md (callout, code, open_in_editor), writes screenshots, exits 1 on a failure.
//   node build.mjs && node test/code-fixture.mjs [out-dir]
import http from 'node:http';
import { readFileSync, existsSync, mkdirSync } from 'node:fs';
import { join, resolve, dirname, extname } from 'node:path';
import { chromium } from 'playwright-core';
import { highlight, normalizeCode, normalizeCallout, normalizePoint } from '../src/code.js';

const here = dirname(new URL(import.meta.url).pathname);
const root = resolve(here, '../..');
const dist = resolve(here, '../dist');
const out = resolve(process.argv[2] ?? join(here, 'out'));
mkdirSync(out, { recursive: true });

let failed = 0;
const check = (name, ok, detail = '') => {
  if (!ok) failed++;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}${detail ? `  ${detail}` : ''}`);
};

// --- the tokenizer and the message cleaning, in node -------------------------------------------------------------
const cls = (lines, lang, line) => highlight(lines, lang)[line].map(([c, s]) => `${c ?? '-'}:${s}`);
check('rust lifetime is not a string', !cls(["fn f<'a, 'b>(x: &'a str) {}"], 'rust', 0).some((t) => t.startsWith('str:')));
check('rust char is a string', cls(["let c = 'x';"], 'rs', 0).includes("str:'x'"));
check('python triple quote runs over lines', cls(['s = """a', 'b""" + 1'], 'python', 1)[0] === 'str:b"""' && cls(['s = """a', 'b""" + 1'], 'python', 1).includes('num:1'));
check('block comment runs over lines', cls(['/* a', 'b */ x'], 'js', 1)[0] === 'com:b */');
check('# inside a url is not a yaml comment', !cls(['url: http://x#y'], 'yaml', 0).some((t) => t.startsWith('com:')));
check('unknown language is plain', JSON.stringify(highlight(['let x = 1'], 'brainfuck')) === '[[[null,"let x = 1"]]]');
check('language from the path', highlight(['let x = 1'], '', 'a/b.swift')[0][0][0] === 'kw');
const c = normalizeCode({ path: 'a.rs', start: 10, lines: ['a', 'b', 'c'], focus: [12, 5], notes: [{ line: 11, text: ' hi\n there ' }, { line: 99, text: 'far' }, { line: 10, text: '' }, { line: 10, text: 'x'.repeat(200) }] });
check('focus is sorted and clamped to the lines shown', JSON.stringify(c.focus) === '[10,12]');
check('notes: off-range and empty dropped, text flattened and cut to 80', c.notes.length === 2 && c.notes[0].text === 'hi there' && [...c.notes[1].text].length === 80);
check('callout text cut to 140, null node is no callout', [...normalizeCallout({ node: 'n', text: 'x'.repeat(300) }).text].length === 140 && normalizeCallout({ node: null, text: 'x' }) === null);

// --- the built page in Chrome ------------------------------------------------------------------------------------
const types = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2' };
const server = http.createServer((req, res) => {
  const f = join(dist, decodeURIComponent(req.url.split('?')[0].replace(/^\/x\//, '/')) || 'index.html');
  const file = f.endsWith('/') ? join(f, 'index.html') : f;
  if (!file.startsWith(dist) || !existsSync(file)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[extname(file)] ?? 'application/octet-stream' });
  res.end(readFileSync(file));
}).listen(0, '127.0.0.1');
await new Promise((r) => server.on('listening', r));
const chrome = process.env.CHROME ?? `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1259/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
const browser = await chromium.launch({ executablePath: chrome, headless: true });
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
const errors = [];
const otherHosts = [];
page.on('request', (r) => { if (!/^(http:\/\/127\.0\.0\.1|data:|blob:)/.test(r.url())) otherHosts.push(r.url()); });
page.on('pageerror', (e) => errors.push(e.message));
// Excalidraw's own unload listener, which this Chrome refuses: there with or without the panel.
page.on('console', (m) => { if (m.type() === 'error' && !m.text().includes('unload is not allowed')) errors.push(m.text()); });
await page.addInitScript(() => {
  window.__sent = [];
  window.WebSocket = class {
    static OPEN = 1;
    constructor() { this.readyState = 1; window.__ws = this; setTimeout(() => { this.onopen?.(); window.__feed({ type: 'scene', data: null }); }, 0); }
    send(m) { window.__sent.push(JSON.parse(m)); }
    close() {}
  };
  window.__feed = (o) => window.__ws.onmessage({ data: JSON.stringify(o) });
});
await page.goto(`http://127.0.0.1:${server.address().port}/x/`);
await page.waitForFunction(() => window.__feed && window.__robinCheck);

const graph = {
  title: 'Robin',
  groups: [{ id: 'mac', label: 'On the Mac' }],
  nodes: [
    { id: 'app', label: 'Robin.app', kind: 'box', group: 'mac' },
    { id: 'daemon', label: 'Daemon link', kind: 'box', group: 'mac' },
    { id: 'robind', label: 'robind', kind: 'box', group: 'mac' },
    { id: 'brain', label: 'Model call', kind: 'actor' },
    { id: 'board', label: 'Lesson board', kind: 'box' },
    { id: 'mem', label: 'memory.db', kind: 'store' },
  ],
  edges: [
    { from: 'app', to: 'daemon', label: 'socket' }, { from: 'daemon', to: 'robind', label: 'JSON frames' },
    { from: 'robind', to: 'brain' }, { from: 'robind', to: 'board', label: 'WebSocket' }, { from: 'robind', to: 'mem' },
  ],
};
const feed = (m) => page.evaluate((o) => window.__feed(o), m);
const sent = (type) => page.evaluate((t) => window.__sent.filter((m) => m.type === t), type);
const box = (sel) => page.evaluate((s) => { const r = document.querySelector(s)?.getBoundingClientRect(); return r ? { x: r.x, y: r.y, w: r.width, h: r.height, r: r.right, b: r.bottom } : null; }, sel);
const node = (id) => page.evaluate((i) => window.__robinScreenBox(`rb-n-${i}`), id);

await feed({ type: 'graph', rev: 1, graph });
await page.waitForFunction(() => window.__robinCheck().shapes === 6);
await page.waitForTimeout(1200);
await page.screenshot({ path: join(out, 'before.png') });

// C1: callout --------------------------------------------------------------------------------------------------------
const evil = '<img src=x onerror="window.__pwn=1"> robind owns the model call & the board';
await feed({ type: 'callout', node: 'robind', text: evil });
await page.waitForFunction(() => document.querySelector('.robin-callout')?.style.opacity === '1');
const bub = await box('.robin-callout'), nb = await node('robind');
check('C1 bubble sits above the node and over its middle', bub.b <= nb.y && bub.x < nb.x + nb.w / 2 && bub.r > nb.x + nb.w / 2, `bubble bottom ${bub.b.toFixed(0)} node top ${nb.y.toFixed(0)}`);
check('C1 text is escaped', (await page.evaluate(() => [window.__pwn, document.querySelector('.robin-callout img'), document.querySelector('.robin-callout').textContent.startsWith('<img')])).join() === ',,true');
await feed({ type: 'callout', node: 'brain', text: 'The model call is one JSON turn.' });
await page.waitForTimeout(400);
check('C1 one callout at a time', (await page.locator('.robin-callout').count()) === 1 && (await page.locator('.robin-callout').textContent()) === 'The model call is one JSON turn.');
await feed({ type: 'callout', node: null, text: '' });
await page.waitForTimeout(100);
check('C1 null node removes it', (await page.locator('.robin-callout').count()) === 0);

// The ring on the node being talked about ---------------------------------------------------------------------------
await feed({ type: 'point', node: 'robind', show: false });
await page.waitForFunction(() => document.querySelector('.robin-ring')?.style.opacity === '1');
await page.waitForTimeout(250);
const around = (r, n) => r.x < n.x && r.y < n.y && r.r > n.x + n.w && r.b > n.y + n.h && r.w - n.w < 20;
check('ring is around the node', around(await box('.robin-ring'), await node('robind')));
await page.screenshot({ path: join(out, 'ring.png') });
await page.waitForTimeout(2500);
await feed({ type: 'point', node: 'mem', show: false });
await page.waitForTimeout(2500);
check('ring moves to the next node, one at a time, and naming a node starts its time again', (await page.locator('.robin-ring').count()) === 1 && around(await box('.robin-ring'), await node('mem')));
await page.waitForTimeout(2000);
check('ring goes away by itself', (await page.locator('.robin-ring').count()) === 0);
await feed({ type: 'point', node: 'gone', show: true });
await page.waitForTimeout(200);
check('ring on a node that is not there shows nothing', (await page.evaluate(() => document.querySelector('.robin-ring')?.style.opacity)) !== '1');
await page.mouse.move(700, 500);
for (let i = 0; i < 6; i++) await page.mouse.wheel(0, 900);
await page.waitForTimeout(300);
const away = await node('brain');
await feed({ type: 'point', node: 'brain', show: false });
await page.waitForTimeout(300);
const still = await node('brain');
await feed({ type: 'point', node: 'brain', show: true });
await page.waitForTimeout(500);
const back = await node('brain');
check('asked for: a node off screen comes into view; following the talk never moves the view', away.y + away.h < 0 && still.y === away.y && back.y > 0 && back.y + back.h < 900, `${away.y.toFixed(0)} -> ${back.y.toFixed(0)}`);
check('a point without a node is ignored', normalizePoint({ node: null }) === null && normalizePoint({}) === null);

// C2: code panel ---------------------------------------------------------------------------------------------------
const src = readFileSync(join(root, 'native/macos/Robin/Sources/Daemon.swift'), 'utf8').split('\n');
const start = 205, lines = src.slice(start - 1, start - 1 + 40), focus = [209, 213];
lines[0] = '    // The lines of the file move, and the highlighter needs a comment to show.';
const notes = [
  { line: 209, text: 'Only transcripts get the speaking flag: it is added here, for every sender.' },
  { line: 211, text: 'Encoded on the caller\u2019s thread, written on a private queue.' },
  { line: 211, text: 'Second note on the same line stacks above it.' },
  { line: 225, text: 'Dropped and counted when the socket is down.' },
];
await feed({ type: 'callout', node: 'daemon', text: 'The only door to robind: every message goes through send().' });
await feed({ type: 'code', path: 'native/macos/Robin/Sources/Daemon.swift', lang: 'swift', start, lines, focus, notes });
await page.waitForSelector('#robin-code .robin-line');
await page.waitForTimeout(1500);
const board = await box('#robin-board'), codeBox = await box('#robin-code');
check('C2 docked right, about 55/45', Math.abs(board.w / 1440 - 0.55) < 0.01 && Math.abs(codeBox.w / 1440 - 0.45) < 0.01 && codeBox.x >= board.r - 1, `board ${board.w.toFixed(0)} code ${codeBox.w.toFixed(0)}`);
check('C2 header shows the path', (await page.locator('.robin-code-path').textContent()) === 'native/macos/Robin/Sources/Daemon.swift');
check('C2 numbers start at start', (await page.locator('.robin-ln').first().textContent()) === String(start));
check('C2 highlighted', (await page.locator('.tk-kw').count()) > 5 && (await page.locator('.tk-str').count()) > 0 && (await page.locator('.tk-com').count()) > 0);
check('C2 focus lines marked', (await page.locator('.robin-line.focus').count()) === 5 && (await page.locator('.robin-line.focus .robin-ln').allTextContents()).join() === '209,210,211,212,213');
const geo = await page.evaluate(() => {
  const body = document.querySelector('.robin-code-body').getBoundingClientRect();
  const r = (el) => { const b = el.getBoundingClientRect(); return { t: b.top, b: b.bottom, l: b.left, r: b.right }; };
  const groups = [...document.querySelectorAll('.robin-code-group')];
  const lineOf = (n) => r(groups.find((g) => g.dataset.group === String(n)).querySelector('.robin-line'));
  const focus = [...document.querySelectorAll('.robin-line.focus')].map(r);
  const noteRows = [...document.querySelectorAll('.robin-note')].map((el) => ({ text: el.textContent, ...r(el), line: Number(el.closest('.robin-code-group').dataset.group) }));
  return { body: { t: body.top, b: body.bottom }, lineOf: Object.fromEntries(noteRows.map((n) => [n.line, lineOf(n.line)])), focus, noteRows };
});
check('C2 focus scrolled into view', geo.focus.every((f) => f.t >= geo.body.t - 1 && f.b <= geo.body.b + 1), `body ${geo.body.t.toFixed(0)}..${geo.body.b.toFixed(0)}, focus ${geo.focus[0].t.toFixed(0)}..${geo.focus.at(-1).b.toFixed(0)}`);
const lastNote = (line) => geo.noteRows.filter((n) => n.line === line).at(-1);
check('C2 the notes of a line sit right above it', geo.noteRows.length === 4 && [209, 211, 225].every((l) => lastNote(l).b <= geo.lineOf[l].t && geo.lineOf[l].t - lastNote(l).b < 14), [209, 211, 225].map((l) => `${l}:${(geo.lineOf[l].t - lastNote(l).b).toFixed(0)}`).join(' '));
check('C2 two notes on one line stack, none on top of another', (() => { const s = geo.noteRows.filter((n) => n.line === 211); return s.length === 2 && s[0].b <= s[1].t; })());
check('C2 no note covers a focus line', geo.noteRows.every((n) => geo.focus.every((f) => n.b <= f.t || n.t >= f.b)));
const callBox = await box('.robin-callout');
check('C2 board keeps working: callout still above its node in the narrower board', callBox && callBox.b <= (await node('daemon')).y);
await feed({ type: 'graph', rev: 2, graph: { ...graph, nodes: [...graph.nodes, { id: 'extra', label: 'Added while the panel is open', kind: 'note' }], edges: [...graph.edges, { from: 'robind', to: 'extra' }] } });
await page.waitForFunction(() => window.__robinCheck().shapes === 7);
await page.waitForTimeout(900);
const shapesInPane = await page.evaluate(() => { const w = document.querySelector('#robin-board').getBoundingClientRect(); return [...document.querySelectorAll('canvas')].length > 0 && w.width; });
check('C2 a graph update still draws while the panel is open', shapesInPane > 0);
const fits = await page.evaluate((ids) => ids.every((i) => { const b = window.__robinScreenBox(`rb-n-${i}`); return b.x >= 0 && b.x + b.w <= document.querySelector('#robin-board').clientWidth; }), ['app', 'daemon', 'robind', 'brain', 'board', 'mem', 'extra']);
check('C2 the drawing is fitted to the narrower board', fits);
await page.screenshot({ path: join(out, 'after.png') });
await page.locator('#robin-code').screenshot({ path: join(out, 'panel.png') });

// C1 with the panel open: the callout follows its node when the view pans.
await feed({ type: 'callout', node: 'robind', text: 'robind is the daemon: it owns the model call and the board.' });
await page.waitForTimeout(400);
const [p1, n1] = [await box('.robin-callout'), await node('robind')];
await page.mouse.move(300, 600);
await page.mouse.wheel(0, 120);
await page.waitForTimeout(400);
const [p2, n2] = [await box('.robin-callout'), await node('robind')];
check('C1 follows the node when the view pans', Math.abs((p2.b - n2.y) - (p1.b - n1.y)) < 2 && Math.abs(n2.y - n1.y) > 20, `node moved ${(n2.y - n1.y).toFixed(0)} px, bubble gap ${(p2.b - n2.y).toFixed(1)}`);

// C3
await page.locator('.robin-code-open').click();
const opens = await sent('open_in_editor');
check('C3 open_in_editor carries the path and the focus start', opens.length === 1 && opens[0].path === 'native/macos/Robin/Sources/Daemon.swift' && opens[0].line === 209, JSON.stringify(opens));

// Escaping
await feed({ type: 'code', path: 'x/<b>evil</b>.js', lang: 'js', start: 1, lines: ['<script>window.__pwn2 = 1</script>', 'const s = "<img src=x onerror=window.__pwn3=1>";'], focus: [1, 1], notes: [{ line: 1, text: '<b>bold</b> & <i>it</i>' }] });
await page.waitForTimeout(300);
const esc = await page.evaluate(() => ({ pwn: [window.__pwn2, window.__pwn3], injected: document.querySelectorAll('#robin-code b, #robin-code i, #robin-code img, #robin-code script').length, src: document.querySelector('.robin-src').textContent, note: document.querySelector('.robin-note').textContent, path: document.querySelector('.robin-code-path').textContent }));
check('C2 text is escaped (lines, notes, path)', !esc.pwn[0] && !esc.pwn[1] && esc.injected === 0 && esc.src === '<script>window.__pwn2 = 1</script>' && esc.note === '<b>bold</b> & <i>it</i>' && esc.path === 'x/<b>evil</b>.js', JSON.stringify(esc));

// 400 lines
const big = readFileSync(join(root, 'crates/robind/src/diagram/board.rs'), 'utf8').split('\n').slice(0, 400);
const bigNotes = Array.from({ length: 12 }, (_, i) => ({ line: 20 + i * 30, text: `Note ${i + 1} on line ${20 + i * 30}` }));
const t = await page.evaluate(async ({ lines, notes }) => {
  const t0 = performance.now();
  window.__feed({ type: 'code', path: 'crates/robind/src/diagram/board.rs', lang: 'rust', start: 1, lines, focus: [300, 306], notes });
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const render = performance.now() - t0;
  await new Promise((r) => setTimeout(r, 1200));
  // Scroll the whole panel and look at the frame times.
  const body = document.querySelector('.robin-code-body');
  const gaps = [];
  let prev = performance.now();
  await new Promise((done) => {
    let y = 0;
    const step = () => { const now = performance.now(); gaps.push(now - prev); prev = now; y += 60; body.scrollTop = y; if (y < body.scrollHeight) requestAnimationFrame(step); else done(); };
    requestAnimationFrame(step);
  });
  gaps.sort((a, b) => a - b);
  return { render: Math.round(render), rows: document.querySelectorAll('.robin-line').length, p95: Math.round(gaps[Math.floor(gaps.length * 0.95)]), max: Math.round(gaps.at(-1)) };
}, { lines: big, notes: bigNotes });
check('C2 400 lines render in under 400 ms and scroll without long frames', t.rows === 400 && t.render < 400 && t.p95 < 50, JSON.stringify(t));
await page.screenshot({ path: join(out, 'after-400.png') });

// Close
await feed({ type: 'code', path: null });
await page.waitForTimeout(500);
const closed = await box('#robin-board');
check('C2 path null closes the panel and the board is full width again', (await page.locator('#robin-code').count()) === 0 && Math.abs(closed.w - 1440) < 2);
// Pointing on a drawing larger than the window, even at the smallest zoom (fresh page: no view the user chose) ----
await page.reload();
await page.waitForFunction(() => window.__feed && window.__robinCheck);
const ids = Array.from({ length: 120 }, (_, i) => `s${i}`);
await feed({ type: 'graph', rev: 1, graph: {
  title: 'Large', groups: [],
  nodes: ids.map((id, i) => ({ id, label: `Service number ${i}`, kind: 'box' })),
  edges: ids.slice(1).map((id, i) => ({ from: ids[Math.floor(i / 3)], to: id })),
} });
await page.waitForFunction(() => window.__robinCheck().shapes === 120, null, { timeout: 90000 });
await page.waitForTimeout(2000);
const boxes = () => page.evaluate((list) => list.map((id) => ({ id, ...window.__robinScreenBox(`rb-n-${id}`) })), ids);
const inside = (b) => b.x >= 0 && b.y >= 0 && b.x + b.w <= 1440 && b.y + b.h <= 900;
const fromMiddle = (b) => Math.hypot(b.x + b.w / 2 - 720, b.y + b.h / 2 - 450);
const furthest = async () => (await boxes()).sort((a, b) => fromMiddle(b) - fromMiddle(a))[0];
const zoomOf = (b, was) => (0.3 * b.w) / was.w; // the fitted view is at the smallest zoom, 0.3
const far = await furthest();
await feed({ type: 'point', node: far.id, show: true });
await page.waitForTimeout(600);
const found = await node(far.id);
check('large drawing: the pointed shape ends up in the window at a readable zoom', !inside(far) && inside(found) && zoomOf(found, far) >= 0.69, `${far.x.toFixed(0)},${far.y.toFixed(0)} -> ${found.x.toFixed(0)},${found.y.toFixed(0)} zoom ${zoomOf(found, far).toFixed(2)}`);
await page.screenshot({ path: join(out, 'point-large.png') });
await feed({ type: 'point', node: far.id, show: true });
await page.waitForTimeout(400);
const again = await node(far.id);
check('a shape visible at a readable size does not move the view', inside(again) && again.x === found.x && again.y === found.y && again.w === found.w);

// A point while the user drags a shape waits for the drop.
await page.mouse.move(700, 500);
await page.mouse.wheel(100, 100);
await page.waitForTimeout(400);
const held = (await boxes()).find((b) => b.x > 100 && b.x + b.w < 1300 && b.y > 150 && b.y + b.h < 800);
const target = await furthest();
await page.mouse.move(held.x + held.w / 2, held.y + held.h / 2);
await page.mouse.down();
await page.mouse.move(held.x + held.w / 2 + 40, held.y + held.h / 2 + 30, { steps: 5 });
await feed({ type: 'point', node: target.id, show: true });
await page.waitForTimeout(700);
const during = await node(target.id);
await page.mouse.up();
await page.waitForTimeout(700);
const after = await node(target.id);
check('a point during a drag waits for the drop, then shows the shape', !inside(target) && during.x === target.x && during.y === target.y && during.w === target.w && inside(after), `target held at ${during.x.toFixed(0)},${during.y.toFixed(0)} (was ${target.x.toFixed(0)},${target.y.toFixed(0)}) -> ${after.x.toFixed(0)},${after.y.toFixed(0)}`);

check('page had no errors', errors.length === 0, errors.slice(0, 3).join(' | '));
check('page made no request to another host', otherHosts.length === 0, otherHosts.slice(0, 3).join(' | '));

// Side by side: the board as it was (status pill, its sibling) next to the board with the new surfaces, same viewport.
const sbs = await browser.newPage({ viewport: { width: 1440, height: 470 } });
const img = (f) => `data:image/png;base64,${readFileSync(join(out, f)).toString('base64')}`;
await sbs.setContent(`<body style="margin:0;display:flex;gap:8px;background:#868e96"><figure style="margin:0"><img width="716" src="${img('before.png')}"><figcaption style="font:600 13px system-ui;color:#fff;padding:4px">before: board with its status pill</figcaption></figure><figure style="margin:0"><img width="716" src="${img('after.png')}"><figcaption style="font:600 13px system-ui;color:#fff;padding:4px">after: callout, code panel, same status pill (fixture data)</figcaption></figure></body>`);
await sbs.screenshot({ path: join(out, 'side-by-side.png') });

await browser.close();
server.close();
console.log(failed ? `\n${failed} check(s) failed` : '\nall checks passed', `\nscreenshots: ${out}`);
process.exit(failed ? 1 : 0);
