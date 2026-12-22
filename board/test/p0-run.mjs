// P0 end-to-end run in isolation: its own robind (temp socket, audit and boards dir), the board in a headless
// Chrome for Testing, and either Robin.app fed a WAV (--wav) or transcripts sent straight to the socket (--text).
// Never touches the user's running Robin or browser.
//
//   node board/test/p0-run.mjs --wav talk.wav --exit-after 230 --shot docs/p0-board.png
//   node board/test/p0-run.mjs --text board/test/talk.json
import { spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, existsSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, dirname } from 'node:path';
import net from 'node:net';
import { chromium } from 'playwright-core';

const args = Object.fromEntries(process.argv.slice(2).reduce((a, x, i, all) => (x.startsWith('--') ? [...a, [x.slice(2), all[i + 1]?.startsWith('--') ? '1' : all[i + 1] ?? '1']] : a), []));
const root = resolve(dirname(new URL(import.meta.url).pathname), '../..');
const tmp = mkdtempSync(join(tmpdir(), 'robin-p0-'));
const sock = join(tmp, 'robind.sock');
const auditPath = join(tmp, 'audit.jsonl');
const boards = join(tmp, 'boards');
const chrome = args.chrome ?? `${process.env.HOME}/Library/Caches/ms-playwright/chromium-1259/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing`;
const robindBin = args.robind ?? join(root, 'build/Robin.app/Contents/MacOS/robind');
const appBin = join(root, 'build/Robin.app/Contents/MacOS/Robin');
const t0 = Date.now();
const log = (...a) => console.log(`[p0 ${((Date.now() - t0) / 1000).toFixed(1)}s]`, ...a);

const daemon = spawn(robindBin, ['--socket', sock, '--audit', auditPath], {
  env: { ...process.env, ROBIN_BOARD_NO_OPEN: '1', ROBIN_BOARDS_DIR: boards, ...(args.debug ? { ROBIN_DIAGRAM_DEBUG: '1' } : {}) },
  stdio: ['ignore', 'ignore', 'pipe'],
});
let page, browser;
const points = []; // the ring's messages: {t, node, show}
const boardUrl = new Promise((ok) => {
  let buf = '';
  daemon.stderr.on('data', (d) => {
    buf += d;
    for (;;) {
      const i = buf.indexOf('\n');
      if (i < 0) break;
      const line = buf.slice(0, i); buf = buf.slice(i + 1);
      if (/diagram|board|presence|error|fatal|debug/i.test(line) || (args.debug && line.startsWith('{'))) log(line);
      const m = line.match(/robind: board (http:\/\/127\.0\.0\.1:\d+\/\w+\/)/);
      if (m) ok(m[1]);
    }
  });
});
boardUrl.then(async (url) => {
  browser = await chromium.launch({ executablePath: chrome, headless: true });
  page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  page.on('websocket', (ws) => ws.on('framereceived', ({ payload }) => {
    const m = JSON.parse(payload);
    if (m.type === 'point') points.push({ t: Date.now(), node: m.node, show: m.show });
  }));
  page.on('console', (m) => { if (m.text().startsWith('robin edit')) log(m.text()); if (m.type() === 'error' && !m.text().includes('esm.sh')) log('page error:', m.text().slice(0, 200)); });
  let blocked = 0;
  page.on('request', (r) => { if (!r.url().startsWith('http://127.0.0.1') && !r.url().startsWith('data:') && blocked++ < 3) log('request to another host:', r.url().slice(0, 140)); });
  page.on('requestfailed', (r) => { if (r.url().startsWith('http://127.0.0.1')) log('request failed:', r.url().slice(0, 120)); });
  page.on('response', (r) => { if (r.status() >= 400) log('HTTP', r.status(), r.url().replace(/\/\w{32}\//, '/<token>/').slice(0, 120)); });
  process.on('exit', () => console.log(`[p0] requests to other hosts: ${blocked}`));
  await page.goto(url);
  log('board open');
});

await new Promise((r) => setTimeout(r, 600));
if (!existsSync(sock)) await new Promise((r) => setTimeout(r, 1500));

// --edit-at N: after script line N, edit the board with the mouse and keyboard like a user: move the first shape,
// rename the second, delete the third. robind must keep these changes and tell the model.
let edits = null;
async function userEdits() {
  await new Promise((r) => setTimeout(r, 1000));
  const labels = (await page.evaluate(() => window.__robinCheck())).labels;
  if (labels.length < 3) { log('edit: fewer than 3 shapes'); return null; }
  const box = (id) => page.evaluate((i) => window.__robinScreenBox(i), `rb-n-${id}`);
  // Shapes clear of the style panel Excalidraw opens on the left when something is selected.
  const clear = [];
  for (const [id] of labels) { const b = await box(id); if (b && b.x + b.w / 2 > 320) clear.push(id); }
  if (clear.length < 3) { log('edit: fewer than 3 shapes clear of the left panel'); return null; }
  const [moved, renamed, deleted] = clear;
  const pause = (ms) => page.waitForTimeout(ms);
  let b = await box(moved);
  const [cx, cy] = [b.x + b.w / 2, b.y + b.h / 2];
  await page.mouse.click(cx, cy);
  await pause(150);
  await page.mouse.down();
  for (let i = 1; i <= 12; i++) { await page.mouse.move(cx + 4 * i, cy + 14 * i); await pause(16); }
  await page.mouse.up();
  log('edit: move', JSON.stringify(b), '->', JSON.stringify(await box(moved)));
  await page.keyboard.press('Escape');
  await pause(300);
  b = await box(renamed);
  await page.mouse.dblclick(b.x + b.w / 2, b.y + b.h / 2);
  await page.waitForTimeout(300);
  await page.keyboard.press('Meta+A');
  await page.keyboard.type('Renamed By User');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(300);
  await page.keyboard.press('Escape');
  await pause(300);
  b = await box(deleted);
  await page.mouse.click(b.x + b.w / 2, b.y + b.h / 2);
  await pause(150);
  await page.keyboard.press('Delete');
  await page.keyboard.press('Escape');
  await page.waitForTimeout(1500);
  log(`edit: moved ${moved}, renamed ${renamed}, deleted ${deleted}`);
  return { moved, renamed, deleted };
}

if (args.wav) {
  // --app-log FILE keeps the app's log with ROBIN_TRACE=1 (recognised text, test audio only).
  const app = spawn(appBin, ['--no-daemon', '--audio-file', resolve(args.wav), '--exit-after', String(args['exit-after'] ?? 240)], {
    env: { ...process.env, ROBIN_SOCKET: sock, ...(args['app-log'] ? { ROBIN_TRACE: '1' } : {}) }, stdio: ['ignore', 'ignore', 'pipe'],
  });
  const { createWriteStream } = await import('node:fs');
  const appLog = args['app-log'] ? createWriteStream(resolve(args['app-log'])) : null;
  app.stderr.on('data', (d) => appLog?.write(d));
  await new Promise((r) => app.on('exit', r));
  log('app exited');
} else {
  // Transcript mode: each line becomes a partial (with a pause) and then a final, like the app sends them. A line that
  // is a list is one utterance the app keeps open over the pauses between its parts (--pause ms, default 2500), as in a
  // meeting. --pace: ms for three words (default 180; people speak at about 1100).
  const pace = Number(args.pace ?? 180);
  const script = JSON.parse(readFileSync(args.text, 'utf8'));
  const c = net.createConnection(sock);
  await new Promise((r) => c.on('connect', r));
  const send = (o) => { const b = Buffer.from(JSON.stringify(o)); const h = Buffer.alloc(4); h.writeUInt32BE(b.length); c.write(Buffer.concat([h, b])); };
  send({ type: 'hello', version: 'p0-test', pid: process.pid });
  let u = 1;
  for (const line of script) {
    if (Array.isArray(line)) {
      let text = '';
      for (const [k, part] of line.entries()) {
        const ws = part.split(' ');
        for (let i = 3; i < ws.length + 3; i += 3) {
          send({ type: 'transcript', utterance: u, text: `${text} ${ws.slice(0, i).join(' ')}`.trim(), final: false, t_speech_end: null, t_heard: Date.now() });
          await new Promise((r) => setTimeout(r, pace));
        }
        text = `${text} ${part}`.trim();
        const end = Date.now();
        await new Promise((r) => setTimeout(r, 120));
        send({ type: 'transcript', utterance: u, text, final: false, t_speech_end: end, t_heard: Date.now() });
        await new Promise((r) => setTimeout(r, Number(args.pause ?? 2500)));
        if (k === line.length - 1) send({ type: 'transcript', utterance: u, text, final: true, t_speech_end: end, t_heard: Date.now() });
      }
      u++;
      continue;
    }
    const words = line.split(' ');
    for (let i = 1; i <= words.length; i += 3) {
      send({ type: 'transcript', utterance: u, text: words.slice(0, i).join(' '), final: false, t_speech_end: null, t_heard: Date.now() });
      await new Promise((r) => setTimeout(r, pace));
    }
    const end = Date.now();
    await new Promise((r) => setTimeout(r, 120));
    send({ type: 'transcript', utterance: u, text: line, final: false, t_speech_end: end, t_heard: Date.now() });
    await new Promise((r) => setTimeout(r, 900));
    send({ type: 'transcript', utterance: u, text: line, final: true, t_speech_end: end, t_heard: Date.now() });
    u++;
    await new Promise((r) => setTimeout(r, Number(args.gap ?? 2500)));
    if (args['edit-at'] && u - 1 === Number(args['edit-at'])) edits = await userEdits();
  }
  c.end();
}

await new Promise((r) => setTimeout(r, 4000));
const shot = args.shot ? resolve(args.shot) : join(tmp, 'board.png');
let geometry = null;
if (page) {
  mkdirSync(dirname(shot), { recursive: true });
  const ringed = await page.evaluate(() => Boolean(document.querySelector('.robin-ring')));
  await page.screenshot({ path: shot });
  if (ringed) log('the ring is on in the screenshot');
  log('screenshot', shot);
  geometry = await page.evaluate(() => window.__robinCheck?.());
}
daemon.kill('SIGTERM');
if (daemon.exitCode === null && daemon.signalCode === null) await new Promise((r) => daemon.on('exit', r)); // it ends by itself after the app
await browser?.close();

// Report from the audit log (numbers and flags only: it never holds text).
const recs = readFileSync(auditPath, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l));
const turns = recs.filter((r) => r.kind === 'diagram_turn');
const pct = (xs, p) => { const s = xs.filter((x) => typeof x === 'number').sort((a, b) => a - b); return s.length ? s[Math.max(0, Math.ceil(p * s.length) - 1)] : null; };
const col = (k) => turns.map((t) => t.ms[k]);
const line = (k) => { const v = col(k).filter((x) => typeof x === 'number'); return `${k}: p50 ${pct(v, 0.5)} ms, p95 ${pct(v, 0.95)} ms, max ${v.length ? Math.max(...v) : null} ms (n=${v.length})`; };
console.log('\n=== P0 run report ===');
console.log(`audit: ${auditPath}`);
console.log(`board files: ${boards}`);
console.log(`turns: ${turns.length}, drew something: ${turns.filter((t) => t.changed > 0).length}, skipped (no change): ${turns.filter((t) => t.skipped).length}, failed: ${turns.filter((t) => t.error).length}, bad lines: ${turns.reduce((a, t) => a + t.bad_lines, 0)}`);
for (const k of ['speech_end_to_sent', 'speech_end_to_first_token', 'speech_end_to_first_op', 'speech_end_to_drawn', 'sent_to_first_token']) console.log(line(k));
// Per utterance: speech end -> the first new shape drawn for it (later turns of the same utterance add more).
const firstDrawn = new Map();
for (const t of turns) {
  if (t.speech_end == null || typeof t.ms.speech_end_to_drawn !== 'number') continue;
  const k = Math.round(t.speech_end);
  firstDrawn.set(k, Math.min(firstDrawn.get(k) ?? Infinity, t.ms.speech_end_to_drawn));
}
const fd = [...firstDrawn.values()];
console.log(`per utterance, speech end -> first new shape drawn: p50 ${pct(fd, 0.5)} ms, p95 ${pct(fd, 0.95)} ms, max ${fd.length ? Math.max(...fd) : null} ms (n=${fd.length} utterances that drew)`);
const sent = turns.filter((t) => typeof t.ms.speech_end_to_sent === 'number');
const at35 = turns.filter((t) => typeof t.ms.speech_end_to_drawn === 'number' && t.ms.speech_end_to_sent <= 400).map((t) => t.ms.speech_end_to_drawn);
console.log(`turns sent at the pause (<= 400 ms after speech end): ${at35.length} of ${sent.length}; their speech end -> drawn p50 ${pct(at35, 0.5)} p95 ${pct(at35, 0.95)}`);
console.log('sessions:', [...new Set(turns.map((t) => t.session))].join(','), '| other records:', recs.filter((r) => r.kind !== 'diagram_turn').map((r) => r.kind + (r.target ? `:${r.target}` : '') + (r.reason ? `:${r.reason}` : '')).join(', '));
console.log('per turn (session#turn words ops changed skipped first_op drawn):');
for (const t of turns) console.log(`  s${t.session}#${t.turn} w=${t.words} ops=${t.ops} ch=${t.changed} ${t.skipped ? 'SKIP' : '    '} ${t.ms.speech_end_to_first_op ?? '-'} ${t.ms.speech_end_to_drawn ?? '-'}${t.error ? ' ERR ' + t.error : ''}`);
if (geometry) console.log('geometry:', JSON.stringify(geometry));
{
  // The board as saved: what was drawn in the end (test audio only, so the labels are test text).
  const { readdirSync } = await import('node:fs');
  const f = existsSync(boards) && readdirSync(boards).filter((x) => x.endsWith('.excalidraw')).sort().pop();
  const g = f && JSON.parse(readFileSync(join(boards, f), 'utf8')).robin?.graph;
  if (g) {
    console.log(`final board: title ${JSON.stringify(g.title ?? null)}, ${g.nodes.length} nodes, ${g.edges.length} edges, ${g.groups.length} groups`);
    const name = Object.fromEntries(g.nodes.map((n) => [n.id, n.label]));
    console.log('  nodes:', g.nodes.map((n) => n.label).join(' | '));
    console.log('  edges:', g.edges.map((e) => `${name[e.from]} -> ${name[e.to]}${e.label ? ` (${e.label})` : ''}`).join(' | '));
  }
}
const ended = recs.find((r) => r.kind === 'diagram_end');
if (ended) console.log(`words heard ${ended.heard_words}, sent ${ended.sent_words}; pointed on request ${ended.pointed}; ring moved ${points.filter((p, i) => p.node !== points[i - 1]?.node).length} times over ${new Set(points.map((p) => p.node)).size} shapes`);
const reqs = recs.filter((r) => r.kind === 'diagram_turn' && r.requests > 0);
if (reqs.length) console.log(`turns with a request: ${reqs.length}, of which drew: ${reqs.filter((t) => t.changed > 0).length}`);
if (edits) {
  // What robind kept: the saved board's graph.
  const { readdirSync } = await import('node:fs');
  const f = readdirSync(boards).find((x) => x.endsWith('.excalidraw'));
  const g = JSON.parse(readFileSync(join(boards, f), 'utf8')).robin.graph;
  const node = (id) => g.nodes.find((n) => n.id === id);
  console.log('user edits kept:', JSON.stringify({
    moved_pinned: node(edits.moved)?.pin ?? null,
    renamed_label: node(edits.renamed)?.label ?? null,
    deleted_gone: !node(edits.deleted),
  }));
}
