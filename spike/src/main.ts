// P0 spike: people talk, a diagram grows in Excalidraw. Measures speech end -> transcript -> first token -> first shape.
// Usage: node src/main.ts [conversation.wav]   (no file: the live mic)
import { listen, type Utterance } from './ears.ts';
import { Brain } from './brain.ts';
import { Board, type Op } from './diagram.ts';
import { openCanvas } from './canvas.ts';

const wav = process.argv[2];
const canvas = await openCanvas();
const brain = new Brain();
const board = new Board();
const rows: { words: number; stt: number; token?: number; shape?: number; ops: number }[] = [];
let queue: Utterance[] = [];
let chain = Promise.resolve();

// Utterances that arrive while the model is still drawing are sent together, so it never falls behind.
function heard(u: Utterance) {
  queue.push(u);
  chain = chain.then(async () => {
    if (!queue.length) return;
    const batch = queue; queue = [];
    const first = batch[0];
    const row: (typeof rows)[0] = { words: batch.map((b) => b.text).join(' ').split(/\s+/).length, stt: first.transcribedAt - first.endedAt, ops: 0 };
    rows.push(row);
    let pending: Op[] = [];
    let pasting = Promise.resolve();
    const flush = () => {
      const json = board.batch(pending); pending = [];
      if (!json) return;
      pasting = pasting.then(() => canvas.paste(json)).then(() => { row.shape ??= performance.now() - first.endedAt; });
    };
    await brain.hear(batch.map((b) => b.text).join(' '), (op) => {
      if ('skip' in op) return;
      row.ops++; pending.push(op);
      if (!('link' in op)) flush();   // a box goes up at once; links ride with the next box or the end
    }, () => { row.token = performance.now() - first.endedAt; });
    flush();
    await pasting;
    const f = (n?: number) => (n === undefined ? '   -  ' : `${(n / 1000).toFixed(2)}s`);
    console.log(`[robin] ${row.words} words · stt ${f(row.stt)} · first token ${f(row.token)} · first shape ${f(row.shape)} · ${row.ops} ops`);
  });
}

await listen(heard, wav);
await chain;
const pct = (xs: number[], p: number) => { const s = [...xs].sort((a, b) => a - b); return s[Math.min(s.length - 1, Math.floor((s.length - 1) * p))]; };
const shapes = rows.map((r) => r.shape).filter((x): x is number => x !== undefined);
const stts = rows.map((r) => r.stt);
console.log(`\n[robin] ${rows.length} turns, ${await canvas.count()} visible elements on the canvas`);
if (shapes.length) console.log(`[robin] speech end -> shape on canvas: p50 ${(pct(shapes, 0.5) / 1000).toFixed(2)}s, p95 ${(pct(shapes, 0.95) / 1000).toFixed(2)}s`);
console.log(`[robin] speech end -> transcript: p50 ${(pct(stts, 0.5) / 1000).toFixed(2)}s, p95 ${(pct(stts, 0.95) / 1000).toFixed(2)}s`);
await canvas.shot(process.env.ROBIN_SHOT ?? 'spike-result.png');
brain.close();
await canvas.close();
