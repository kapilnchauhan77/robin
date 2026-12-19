// Audio in real time -> utterances. The source is a WAV played at real-time pace (repeatable) or the live mic
// (ffmpeg, AVFoundation). An energy endpointer cuts an utterance after 500 ms of quiet; Hex transcribes it on the device.
import { spawn, execFile } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const RATE = 16000, FRAME = 320;   // 20 ms of 16-bit mono
const QUIET_MS = 500, MIN_SPEECH_MS = 300;

export interface Utterance { text: string; endedAt: number; transcribedAt: number }
export const dropped = { short: 0, empty: 0 };

function pcmSource(wav?: string): NodeJS.ReadableStream {
  const args = wav
    ? ['-re', '-i', wav, '-f', 's16le', '-ac', '1', '-ar', String(RATE), '-']
    : ['-f', 'avfoundation', '-i', ':default', '-f', 's16le', '-ac', '1', '-ar', String(RATE), '-'];
  return spawn('ffmpeg', ['-hide_banner', '-loglevel', 'error', ...args], { stdio: ['ignore', 'pipe', 'inherit'] }).stdout!;
}

function wavFile(pcm: Buffer): string {
  const h = Buffer.alloc(44);
  h.write('RIFF', 0); h.writeUInt32LE(36 + pcm.length, 4); h.write('WAVEfmt ', 8); h.writeUInt32LE(16, 16); h.writeUInt16LE(1, 20); h.writeUInt16LE(1, 22);
  h.writeUInt32LE(RATE, 24); h.writeUInt32LE(RATE * 2, 28); h.writeUInt16LE(2, 32); h.writeUInt16LE(16, 34); h.write('data', 36); h.writeUInt32LE(pcm.length, 40);
  const f = path.join(os.tmpdir(), `robin-${process.pid}-${Date.now()}.wav`);
  fs.writeFileSync(f, Buffer.concat([h, pcm]));
  return f;
}

function transcribe(pcm: Buffer): Promise<string> {
  const f = wavFile(pcm);
  return new Promise((resolve) => execFile('hex', ['transcribe', f], { timeout: 20_000 }, (_e, out) => { fs.rm(f, () => {}); resolve(String(out ?? '').trim()); }));
}

/** Resolves once the source has ended and every utterance has been transcribed and delivered, in order. */
export function listen(onUtterance: (u: Utterance) => void, wav?: string): Promise<void> {
  const src = pcmSource(wav);
  let buf = Buffer.alloc(0), speech: Buffer[] = [], spoke = 0, quiet = 0, floor = 0.01;
  let delivered = Promise.resolve();   // transcripts run in parallel but are handed on in speaking order
  const cut = (endedAt: number) => {
    const pcm = Buffer.concat(speech), long = spoke >= MIN_SPEECH_MS;
    speech = []; spoke = 0; quiet = 0;
    if (!long) { dropped.short++; return; }
    const text = transcribe(pcm);
    delivered = delivered.then(() => text).then((t) => {
      if (t) onUtterance({ text: t, endedAt, transcribedAt: performance.now() }); else dropped.empty++;
    });
  };
  return new Promise((done) => {
    src.on('data', (chunk: Buffer) => {
      const arrived = performance.now();
      buf = Buffer.concat([buf, chunk]);
      while (buf.length >= FRAME * 2) {
        const frame = buf.subarray(0, FRAME * 2); buf = buf.subarray(FRAME * 2);
        let sum = 0;
        for (let i = 0; i < FRAME; i++) { const v = frame.readInt16LE(i * 2) / 32768; sum += v * v; }
        const rms = Math.sqrt(sum / FRAME);
        const loud = rms > Math.max(0.015, floor * 3);
        if (!loud) floor = floor * 0.995 + rms * 0.005;
        if (loud || spoke) speech.push(Buffer.from(frame));
        if (loud) { spoke += 20; quiet = 0; } else if (spoke) quiet += 20;
        // This frame was played (buf.length / 2 / RATE) s before the chunk arrived; speech stopped QUIET_MS before it.
        if (spoke && quiet >= QUIET_MS) cut(arrived - (buf.length / 2 / RATE) * 1000 - QUIET_MS);
      }
    });
    src.on('end', () => {
      if (spoke) cut(performance.now() - quiet);   // speech still going when the input ended
      delivered.then(() => done());
    });
  });
}
