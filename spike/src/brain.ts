// One long-lived Claude Code session on the user's subscription, streaming. Each thing heard goes in as a user
// message; diagram ops come back one JSON line at a time and are handed out the moment each line is complete.
import { spawn } from 'node:child_process';
import readline from 'node:readline';
import type { Op } from './diagram.ts';

const SYSTEM = `You are Robin, drawing a live diagram in Excalidraw of what two people are discussing. You hear their words in pieces.
Reply ONLY with JSON lines, one op per line, no prose, no code fences:
{"add":{"id":"speed","label":"Speed","col":0,"row":1,"color":"yellow"}}   a box (colors: yellow blue red green purple orange gray)
{"note":{"id":"n1","text":"Any one slow -> all slow","col":1,"row":4,"color":"red"}}   a short free note
{"link":{"from":"robin","to":"speed"}}   an arrow between two ids you already added
{"skip":true}   nothing new worth drawing
Grid: col 0-5 left to right, row 0-5 top to bottom; each cell holds one box. Put the main topic at the top, its parts in the row below, and each detail in the SAME column as the box it belongs to, one row lower, so arrows stay short and never cross a box. Never reuse a cell.
Ignore small talk and anything unrelated to the topic being diagrammed: reply {"skip":true}.
Draw only what was actually said. Labels are 1-4 words. At most 5 ops per reply. Never repeat an id you already used. Emit the most important op first.`;

export class Brain {
  private proc = spawn('claude', ['-p', '--model', process.env.ROBIN_MODEL ?? 'haiku', '--effort', 'low', '--system-prompt', SYSTEM, '--tools', '',
    '--settings', '{"disableAllHooks":true}', '--strict-mcp-config', '--disable-slash-commands', '--no-session-persistence',
    '--input-format', 'stream-json', '--output-format', 'stream-json', '--include-partial-messages', '--verbose'],
    { env: { ...process.env, ANTHROPIC_API_KEY: '' }, stdio: ['pipe', 'pipe', 'inherit'] });
  private onOp?: (op: Op) => void;
  private onDone?: () => void;
  private onFirstToken?: () => void;
  private line = '';
  busy = false;

  constructor() {
    readline.createInterface({ input: this.proc.stdout! }).on('line', (raw) => {
      let ev: any;
      try { ev = JSON.parse(raw); } catch { return; }
      const delta = ev.type === 'stream_event' && ev.event?.type === 'content_block_delta' ? ev.event.delta?.text : undefined;
      if (typeof delta === 'string') {
        this.onFirstToken?.(); this.onFirstToken = undefined;
        this.line += delta;
        let i;
        while ((i = this.line.indexOf('\n')) >= 0) { this.emit(this.line.slice(0, i)); this.line = this.line.slice(i + 1); }
      }
      if (ev.type === 'result') { this.emit(this.line); this.line = ''; this.busy = false; this.onDone?.(); }
    });
  }

  private emit(s: string) {
    const t = s.trim().replace(/^```\w*|```$/g, '');
    if (!t.startsWith('{')) return;
    try { this.onOp?.(JSON.parse(t)); } catch { /* half a line: ignore */ }
  }

  /** Sends what was heard; ops arrive through onOp as they stream. Resolves when the reply ends. */
  hear(text: string, onOp: (op: Op) => void, onFirstToken: () => void): Promise<void> {
    this.busy = true;
    this.onOp = onOp; this.onFirstToken = onFirstToken;
    this.proc.stdin!.write(JSON.stringify({ type: 'user', message: { role: 'user', content: [{ type: 'text', text: `Heard: ${text}` }] } }) + '\n');
    return new Promise((r) => { this.onDone = r; });
  }

  close() { this.proc.stdin!.end(); this.proc.kill(); }
}
