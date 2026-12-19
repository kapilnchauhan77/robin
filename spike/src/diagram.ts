// Diagram operations -> Excalidraw clipboard JSON. Positions are on a grid so the model never does pixel math.
// Excalidraw centres every paste on the pointer, so each batch carries two invisible anchors at fixed corners:
// the batch's bounding box is then the same every time, and batches land where the grid says.

export type Op =
  | { add: { id: string; label: string; col: number; row: number; color?: string; shape?: 'rectangle' | 'ellipse' | 'diamond' } }
  | { note: { id: string; text: string; col: number; row: number; color?: string } }
  | { link: { from: string; to: string; label?: string } }
  | { skip: true };

const COL = 230, ROW = 125, W = 190, H = 64;
const ANCHOR_MIN = { x: -400, y: -300 }, ANCHOR_MAX = { x: 1780, y: 1020 };
const FILL: Record<string, string> = { yellow: '#ffec99', blue: '#a5d8ff', red: '#ffc9c9', green: '#b2f2bb', purple: '#d0bfff', orange: '#ffd8a8', gray: '#e9ecef' };
const INK: Record<string, string> = { red: '#e03131', blue: '#1971c2', green: '#2f9e44', orange: '#f08c00', purple: '#6741d9' };

let n = 0;
const uid = () => `r${Date.now().toString(36)}${(n++).toString(36)}`;
const rnd = () => Math.floor(Math.random() * 2 ** 31);

function el(type: string, x: number, y: number, w: number, h: number, more: Record<string, unknown> = {}) {
  return { id: uid(), type, x, y, width: w, height: h, angle: 0, strokeColor: '#1e1e1e', backgroundColor: 'transparent', fillStyle: 'solid',
    strokeWidth: 2, strokeStyle: 'solid', roughness: 1, opacity: 100, groupIds: [], frameId: null, roundness: null, seed: rnd(), version: 1,
    versionNonce: rnd(), isDeleted: false, boundElements: [] as { type: string; id: string }[], updated: Date.now(), link: null, locked: false, ...more };
}
function text(s: string, x: number, y: number, size: number, more: Record<string, unknown> = {}) {
  const lines = s.split('\n');
  return el('text', x, y, Math.max(...lines.map((l) => l.length)) * size * 0.55, lines.length * size * 1.25,
    { text: s, originalText: s, fontSize: size, fontFamily: 5, textAlign: 'center', verticalAlign: 'middle', containerId: null, lineHeight: 1.25, autoResize: true, ...more });
}

/** Keeps the shapes already drawn, so links and later batches know where things are. */
export class Board {
  boxes = new Map<string, { x: number; y: number; w: number; h: number; ellipse: boolean }>();

  /** One batch of ops -> clipboard text, or undefined when there is nothing new to draw. */
  batch(ops: Op[]): string | undefined {
    const out: Record<string, unknown>[] = [];
    for (const op of ops) {
      if ('add' in op) {
        const a = op.add;
        if (this.boxes.has(a.id)) continue;
        const x = a.col * COL, y = a.row * ROW, label = String(a.label).slice(0, 60);
        const shape = a.shape === 'ellipse' || a.shape === 'diamond' ? a.shape : 'rectangle';
        const box = el(shape, x, y, W, H, { backgroundColor: FILL[a.color ?? ''] ?? FILL.yellow, roundness: { type: shape === 'rectangle' ? 3 : 2 } });
        const t = text(label, x + 10, y + H / 2 - 12, 18, { containerId: box.id, width: W - 20 });
        box.boundElements.push({ type: 'text', id: t.id });
        out.push(box, t);
        this.boxes.set(a.id, { x, y, w: W, h: H, ellipse: shape !== 'rectangle' });
      } else if ('note' in op) {
        const a = op.note;
        if (this.boxes.has(a.id)) continue;
        const t = text(wrap(String(a.text).slice(0, 80), 22), a.col * COL, a.row * ROW + H / 2 - 12, 16, { textAlign: 'left', strokeColor: INK[a.color ?? ''] ?? '#1971c2' });
        out.push(t);
        this.boxes.set(a.id, { x: t.x as number, y: t.y as number, w: t.width as number, h: t.height as number, ellipse: false });
      } else if ('link' in op) {
        const a = this.boxes.get(op.link.from), b = this.boxes.get(op.link.to);
        if (!a || !b) continue;
        const [x1, y1] = edge(a, b.x + b.w / 2, b.y + b.h / 2), [x2, y2] = edge(b, a.x + a.w / 2, a.y + a.h / 2);
        out.push(el('arrow', x1, y1, Math.abs(x2 - x1), Math.abs(y2 - y1), { points: [[0, 0], [x2 - x1, y2 - y1]], lastCommittedPoint: null,
          startArrowhead: null, endArrowhead: 'arrow', startBinding: null, endBinding: null, roundness: { type: 2 }, elbowed: false }));
      }
    }
    if (!out.length) return undefined;
    for (const p of [ANCHOR_MIN, ANCHOR_MAX]) out.push(el('rectangle', p.x, p.y, 1, 1, { opacity: 0, strokeColor: 'transparent' }));
    return JSON.stringify({ type: 'excalidraw/clipboard', elements: out, files: {} });
  }
}

/** Breaks a note into lines that fit one grid column. */
function wrap(s: string, max: number) {
  const lines: string[] = [];
  for (const w of s.split(/\s+/)) {
    const last = lines.length - 1;
    if (last >= 0 && (lines[last] + ' ' + w).length <= max) lines[last] += ' ' + w; else lines.push(w);
  }
  return lines.join('\n');
}

function edge(b: { x: number; y: number; w: number; h: number; ellipse: boolean }, tx: number, ty: number) {
  const cx = b.x + b.w / 2, cy = b.y + b.h / 2, dx = tx - cx, dy = ty - cy;
  if (!dx && !dy) return [cx, cy];
  const t = b.ellipse ? 1 / Math.hypot(dx / (b.w / 2), dy / (b.h / 2)) : Math.min(dx ? b.w / 2 / Math.abs(dx) : Infinity, dy ? b.h / 2 / Math.abs(dy) : Infinity);
  return [cx + dx * t * 1.04, cy + dy * t * 1.04];
}
