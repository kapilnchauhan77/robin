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
  page.on('console', (m) => { if (m.type() === 'error' && !m.text().includes('esm.sh')) log('page error:', m.text().slice(0, 200)); });
  let blocked = 0;
  page.on('requestfailed', (r) => { if (r.url().startsWith('http://127.0.0.1')) log('request failed:', r.url().slice(0, 120)); else blocked++; });
  page.on('response', (r) => { if (r.status() >= 400) log('HTTP', r.status(), r.url().replace(/\/\w{32}\//, '/<token>/').slice(0, 120)); });
  process.on('exit', () => blocked && console.log(`[p0] ${blocked} requests to other hosts were blocked by the page's CSP (Excalidraw font fallbacks); none left the machine`));
  await page.goto(url);
  log('board open');
});

await new Promise((r) => setTimeout(r, 600));
if (!existsSync(sock)) await new Promise((r) => setTimeout(r, 1500));

if (args.wav) {
  const app = spawn(appBin, ['--no-daemon', '--audio-file', resolve(args.wav), '--exit-after', String(args['exit-after'] ?? 240)], {
    env: { ...process.env, ROBIN_SOCKET: sock }, stdio: ['ignore', 'ignore', 'pipe'],
  });
  app.stderr.on('data', () => {});
  await new Promise((r) => app.on('exit', r));
  log('app exited');
} else {
  // Transcript mode: each line becomes a partial (with a pause) and then a final, like the app sends them.
  const script = JSON.parse(readFileSync(args.text, 'utf8'));
  const c = net.createConnection(sock);
  await new Promise((r) => c.on('connect', r));
  const send = (o) => { const b = Buffer.from(JSON.stringify(o)); const h = Buffer.alloc(4); h.writeUInt32BE(b.length); c.write(Buffer.concat([h, b])); };
  send({ type: 'hello', version: 'p0-test', pid: process.pid });
  let u = 1;
  for (const line of script) {
    const words = line.split(' ');
    for (let i = 1; i <= words.length; i += 3) {
      send({ type: 'transcript', utterance: u, text: words.slice(0, i).join(' '), final: false, t_speech_end: null, t_heard: Date.now() });
      await new Promise((r) => setTimeout(r, 180));
    }
    const end = Date.now();
    await new Promise((r) => setTimeout(r, 120));
    send({ type: 'transcript', utterance: u, text: line, final: false, t_speech_end: end, t_heard: Date.now() });
    await new Promise((r) => setTimeout(r, 900));
    send({ type: 'transcript', utterance: u, text: line, final: true, t_speech_end: end, t_heard: Date.now() });
    u++;
    await new Promise((r) => setTimeout(r, Number(args.gap ?? 2500)));
  }
  c.end();
}

await new Promise((r) => setTimeout(r, 4000));
const shot = args.shot ? resolve(args.shot) : join(tmp, 'board.png');
let geometry = null;
if (page) {
  mkdirSync(dirname(shot), { recursive: true });
  await page.screenshot({ path: shot });
  log('screenshot', shot);
  geometry = await page.evaluate(() => window.__robinCheck?.());
}
daemon.kill('SIGTERM');
await new Promise((r) => daemon.on('exit', r));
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
console.log('sessions:', [...new Set(turns.map((t) => t.session))].join(','), '| other records:', recs.filter((r) => r.kind !== 'diagram_turn').map((r) => r.kind + (r.target ? `:${r.target}` : '') + (r.reason ? `:${r.reason}` : '')).join(', '));
console.log('per turn (session#turn words ops changed skipped first_op drawn):');
for (const t of turns) console.log(`  s${t.session}#${t.turn} w=${t.words} ops=${t.ops} ch=${t.changed} ${t.skipped ? 'SKIP' : '    '} ${t.ms.speech_end_to_first_op ?? '-'} ${t.ms.speech_end_to_drawn ?? '-'}${t.error ? ' ERR ' + t.error : ''}`);
if (geometry) console.log('geometry:', JSON.stringify(geometry));
