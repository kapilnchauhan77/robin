// P0 spike: people talk, a diagram grows in Excalidraw. Measures speech end -> transcript -> first token -> shape drawn.
// Usage: node src/main.ts [conversation.wav]   (no file: the live mic)
import { listen, dropped, type Utterance } from './ears.ts';
import { Brain } from './brain.ts';
import { Board, type Op } from './diagram.ts';
import { openCanvas } from './canvas.ts';

const wav = process.argv[2];
const canvas = await openCanvas();
const brain = new Brain();
const board = new Board();
await brain.warm();   // refuses to run on an API key
const rows: { stt: number; token?: number; shape?: number; ops: number; failed?: boolean }[] = [];
const pastes: number[] = [];
let queue: Utterance[] = [];
let chain = Promise.resolve();
const f = (n?: number) => (n === undefined ? '   -  ' : `${(n / 1000).toFixed(2)}s`);

async function turn() {
  if (!queue.length) return;
  const batch = queue; queue = [];   // whatever was said while the last reply drew goes in together
  const first = batch[0];
  const row: (typeof rows)[0] = { stt: first.transcribedAt - first.endedAt, ops: 0 };
  rows.push(row);
  const skips = brain.skips;
  let pending: Op[] = [];
  let pasting = Promise.resolve();
  const flush = () => {
    const json = board.batch(pending); pending = [];
    if (!json) return;
    pasting = pasting.then(async () => {
      const t = performance.now();
      await canvas.paste(json);
      pastes.push(performance.now() - t);
      row.shape ??= performance.now() - first.endedAt;
    });
  };
  try {
    await brain.hear(batch.map((b) => b.text).join(' '), (op) => {
      row.ops++; pending.push(op);
      if (!('link' in op)) flush();   // a box goes up at once; links ride with the next box or the end
    }, () => { row.token = performance.now() - first.endedAt; });
    flush();
    await pasting;
  } catch (e) {
    row.failed = true;
    console.log(`[robin] turn failed: ${(e as Error).message}`);
  }
  console.log(`[robin] ${batch.length} utterance(s) · stt ${f(row.stt)} · first token ${f(row.token)} · drawn ${f(row.shape)} · ${row.ops} ops${brain.skips > skips ? ' · skipped' : ''}`);
}

await listen((u) => { queue.push(u); chain = chain.then(turn); }, wav);
await chain;

// Nearest-rank percentile, with n and max beside it so a small sample cannot hide.
const stat = (name: string, xs: (number | undefined)[]) => {
  const s = xs.filter((x): x is number => x !== undefined).sort((a, b) => a - b);
  if (!s.length) return console.log(`[robin] ${name}: no samples`);
  const at = (p: number) => s[Math.max(0, Math.ceil(p * s.length) - 1)];
  console.log(`[robin] ${name}: p50 ${f(at(0.5))}, p95 ${f(at(0.95))}, max ${f(s[s.length - 1])} (n=${s.length})`);
};
console.log(`\n[robin] ${rows.length} turns (${rows.filter((r) => r.failed).length} failed), ${brain.skips} skipped as off-topic, ${brain.badLines} unparsable lines, ${board.rejected} ops rejected, ${board.waiting.length} links never drawn`);
console.log(`[robin] utterances dropped: ${dropped.short} too short, ${dropped.empty} no words`);
console.log(`[robin] ${await canvas.count()} shapes on the canvas (boxes, notes, arrows)`);
stat('speech end -> transcript', rows.map((r) => r.stt));
stat('speech end -> first token', rows.map((r) => r.token));
stat('speech end -> drawn', rows.map((r) => r.shape));
stat('one paste', pastes);
await canvas.shot(process.env.ROBIN_SHOT ?? 'spike-result.png');
brain.close();
await canvas.close();
