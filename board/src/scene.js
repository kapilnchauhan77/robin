// Layout -> Excalidraw elements. Every element Robin draws has a stable id derived from the graph id, so a rename
// or a move changes the same element in place. Elements the user adds (any other id) are never touched.
import { SIZE, textWidth } from './layout.js';

export const PREFIX = 'rb-';
export const isRobin = (el) => typeof el.id === 'string' && el.id.startsWith(PREFIX);

const STYLE = {
  box: { type: 'rectangle', stroke: '#1971c2', fill: '#e7f5ff', round: 3 },
  actor: { type: 'ellipse', stroke: '#2f9e44', fill: '#ebfbee', round: 2 },
  store: { type: 'rectangle', stroke: '#6741d9', fill: '#f3f0ff', round: null, width: 3 },
  decision: { type: 'diamond', stroke: '#e8590c', fill: '#fff4e6', round: 2 },
  note: { type: 'rectangle', stroke: '#e0b400', fill: '#fff9db', round: 3, dashed: true, width: 1 },
};

// A node someone asked to highlight ("Robin, highlight Payments"): same shape, louder colours and outline.
export const HIGHLIGHT = { stroke: '#e03131', fill: '#ffec99', width: 4 }; // a stroke no kind uses

const rnd = () => Math.floor(Math.random() * 2 ** 31);
const safe = (s) => String(s).replace(/[^a-zA-Z0-9_-]/g, '_');
export const ids = {
  node: (id) => `${PREFIX}n-${safe(id)}`,
  nodeText: (id) => `${PREFIX}nt-${safe(id)}`,
  group: (id) => `${PREFIX}g-${safe(id)}`,
  groupText: (id) => `${PREFIX}gt-${safe(id)}`,
  edge: (f, t) => `${PREFIX}e-${safe(f)}--${safe(t)}`,
  edgeText: (f, t) => `${PREFIX}et-${safe(f)}--${safe(t)}`,
  title: () => `${PREFIX}title`,
};
export const TITLE_SIZE = 30;

function base(prev, id, type, x, y, w, h, more) {
  const p = prev.get(id);
  return {
    id, type, x, y, width: w, height: h, angle: 0, strokeColor: '#1e1e1e', backgroundColor: 'transparent', fillStyle: 'solid',
    strokeWidth: 2, strokeStyle: 'solid', roughness: 0, opacity: 100, groupIds: [], frameId: null, roundness: null,
    seed: p?.seed ?? rnd(), version: (p?.version ?? 0) + 1, versionNonce: rnd(), isDeleted: false, boundElements: null,
    updated: Date.now(), link: null, locked: false, ...more,
  };
}

function text(prev, id, s, x, y, w, h, size, more) {
  return base(prev, id, 'text', x, y, w, h, {
    text: s, originalText: s, fontSize: size, fontFamily: 6, textAlign: 'center', verticalAlign: 'middle', containerId: null,
    lineHeight: 1.25, autoResize: true, strokeColor: '#1e1e1e', ...more,
  });
}

/** Builds the full list of Robin's elements for a layout. `prev` maps id -> the element as last drawn. */
export function buildElements(graph, lay, prev) {
  const groups = [], arrows = [], shapes = [], texts = [];
  const kindOf = new Map(graph.nodes.map((n) => [n.id, n.kind]));
  const lit = new Set(graph.nodes.filter((n) => n.highlight).map((n) => n.id));
  const bound = new Map(); // shape id -> boundElements

  for (const [gid, g] of lay.groups) {
    groups.push(base(prev, ids.group(gid), 'rectangle', g.x, g.y, g.w, g.h, {
      strokeColor: '#adb5bd', backgroundColor: '#f8f9fa', strokeStyle: 'dashed', strokeWidth: 1, roundness: { type: 3 },
    }));
    if (!g.label) continue;
    const tw = g.label.length * SIZE.group * 0.6;
    groups.push(text(prev, ids.groupText(gid), g.label, g.x + 16, g.y + 12, tw, SIZE.group * 1.25, SIZE.group, {
      textAlign: 'left', verticalAlign: 'top', strokeColor: '#495057',
    }));
  }

  for (const [nid, b] of lay.nodes) {
    const st = STYLE[kindOf.get(nid)] ?? STYLE.box;
    const sid = ids.node(nid), tid = ids.nodeText(nid);
    const hl = lit.has(nid);
    shapes.push(base(prev, sid, st.type, b.x, b.y, b.w, b.h, {
      strokeColor: hl ? HIGHLIGHT.stroke : st.stroke, backgroundColor: hl ? HIGHLIGHT.fill : st.fill,
      strokeWidth: hl ? HIGHLIGHT.width : st.width ?? 2, strokeStyle: st.dashed && !hl ? 'dashed' : 'solid',
      roundness: st.round ? { type: st.round } : null,
    }));
    bound.set(sid, [{ type: 'text', id: tid }]);
    const label = b.lines.join('\n');
    const th = b.lines.length * b.size * 1.25;
    const tw = Math.min(b.w - 16, Math.max(...b.lines.map((l) => l.length)) * b.size * 0.62);
    texts.push(text(prev, tid, label, b.x + (b.w - tw) / 2, b.y + (b.h - th) / 2, tw, th, b.size, { containerId: sid }));
  }

  for (const e of lay.edges) {
    const aid = ids.edge(e.from, e.to);
    const [x0, y0] = e.points[0];
    const pts = e.points.map(([x, y]) => [x - x0, y - y0]);
    const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
    const sId = ids.node(e.from), tId = ids.node(e.to);
    const arrow = base(prev, aid, 'arrow', x0, y0, Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), {
      strokeColor: '#495057', points: pts, lastCommittedPoint: null, startArrowhead: null, endArrowhead: 'arrow', elbowed: false,
      startBinding: { elementId: sId, focus: 0, gap: 1 }, endBinding: { elementId: tId, focus: 0, gap: 1 },
    });
    bound.get(sId)?.push({ type: 'arrow', id: aid });
    bound.get(tId)?.push({ type: 'arrow', id: aid });
    if (e.label && e.labelBox) {
      const tid = ids.edgeText(e.from, e.to);
      arrow.boundElements = [{ type: 'text', id: tid }];
      const l = e.labelBox;
      texts.push(text(prev, tid, e.label, l.x + 4, l.y + 2, l.w - 8, l.h - 4, SIZE.edge, { containerId: aid, strokeColor: '#495057' }));
    }
    arrows.push(arrow);
  }
  for (const s of shapes) s.boundElements = bound.get(s.id) ?? null;
  // The system's name, above the drawing.
  // Before anything else is drawn the title stands alone.
  const b = bounds([...groups, ...arrows, ...shapes]) ?? { x: 0, y: 0 };
  if (graph.title) {
    const w = textWidth(graph.title, TITLE_SIZE);
    texts.push(text(prev, ids.title(), graph.title, b.x, b.y - TITLE_SIZE * 1.25 - 28, w, TITLE_SIZE * 1.25, TITLE_SIZE, {
      textAlign: 'left', verticalAlign: 'top', strokeColor: '#1e1e1e',
    }));
  }
  // Back to front: groups, arrows, shapes, labels.
  return [...groups, ...arrows, ...shapes, ...texts];
}

const lerp = (a, b, f) => a + (b - a) * f;

/** The scene `f` (0..1) of the way from `from` (id -> element) to `to` (list). New elements fade in. */
export function tween(from, to, f) {
  if (f >= 1) return to;
  return to.map((el) => {
    const a = from.get(el.id);
    if (!a) return { ...el, opacity: Math.round(lerp(0, 100, Math.min(1, f * 1.6))) };
    const o = { ...el, x: lerp(a.x, el.x, f), y: lerp(a.y, el.y, f), width: lerp(a.width, el.width, f), height: lerp(a.height, el.height, f) };
    if (el.type === 'arrow' && a.points?.length === el.points.length) {
      o.points = el.points.map((p, i) => [lerp(a.points[i][0], p[0], f), lerp(a.points[i][1], p[1], f)]);
    }
    return o;
  });
}

/** Bounding box of a list of elements. */
export function bounds(els) {
  let x1 = Infinity, y1 = Infinity, x2 = -Infinity, y2 = -Infinity;
  for (const e of els) {
    if (e.isDeleted) continue;
    // Arrow points are relative to (x, y) and can go left or up of it.
    const pts = e.points ? e.points.map(([px, py]) => [e.x + px, e.y + py]) : [[e.x, e.y], [e.x + e.width, e.y + e.height]];
    for (const [px, py] of pts) {
      x1 = Math.min(x1, px); y1 = Math.min(y1, py);
      x2 = Math.max(x2, px); y2 = Math.max(y2, py);
    }
  }
  return x1 === Infinity ? null : { x: x1, y: y1, w: x2 - x1, h: y2 - y1 };
}
