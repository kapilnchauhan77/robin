// Graph -> positions with ELK (layered, orthogonal edges, groups as clusters). Coordinates are absolute.
import ELK from 'elkjs/lib/elk.bundled.js';

const elk = new ELK();
export const FONT = 'Nunito, "Segoe UI", system-ui, sans-serif';
export const SIZE = { node: 20, note: 17, edge: 16, group: 17 };

let ctx;
/** Width of one line of text in px. Fonts may still be loading: a small margin covers the difference. */
export function textWidth(s, size) {
  ctx ??= document.createElement('canvas').getContext('2d');
  ctx.font = `${size}px ${FONT}`;
  return Math.ceil(ctx.measureText(s).width * 1.08);
}

/** Splits a label into at most 2 lines of about `max` px. */
export function wrapLabel(s, size, max) {
  if (textWidth(s, size) <= max) return [s];
  const words = s.split(/\s+/);
  let best = [s], bestW = Infinity;
  for (let i = 1; i < words.length; i++) {
    const a = words.slice(0, i).join(' '), b = words.slice(i).join(' ');
    const w = Math.max(textWidth(a, size), textWidth(b, size));
    if (w < bestW) { best = [a, b]; bestW = w; }
  }
  return best;
}

/** The size of a node's shape, from its kind and label. */
export function nodeBox(n) {
  const size = n.kind === 'note' ? SIZE.note : SIZE.node;
  const lines = wrapLabel(n.label, size, n.kind === 'note' ? 200 : 180);
  const tw = Math.max(...lines.map((l) => textWidth(l, size)));
  const th = lines.length * size * 1.25;
  switch (n.kind) {
    case 'decision': return { w: Math.max(150, tw * 1.7 + 40), h: Math.max(90, th * 2 + 40), lines, size };
    case 'actor': return { w: Math.max(130, tw * 1.3 + 30), h: Math.max(64, th + 34), lines, size };
    case 'note': return { w: Math.max(120, tw + 28), h: th + 24, lines, size };
    default: return { w: Math.max(140, tw + 44), h: Math.max(64, th + 32), lines, size };
  }
}

const ROOT_OPTS = {
  'elk.algorithm': 'layered',
  'elk.direction': 'RIGHT',
  'elk.hierarchyHandling': 'INCLUDE_CHILDREN',
  'elk.edgeRouting': 'ORTHOGONAL',
  'elk.layered.spacing.nodeNodeBetweenLayers': '64',
  'elk.spacing.nodeNode': '36',
  'elk.spacing.edgeNode': '28',
  'elk.spacing.edgeEdge': '16',
  'elk.layered.spacing.edgeNodeBetweenLayers': '28',
  'elk.layered.spacing.edgeEdgeBetweenLayers': '16',
  'elk.spacing.edgeLabel': '6',
  'elk.spacing.componentComponent': '70',
  // Keep the order things were added in: the drawing stays put as it grows.
  'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
  'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
  'elk.edgeLabels.placement': 'CENTER',
  'elk.json.shapeCoords': 'ROOT',
  'elk.json.edgeCoords': 'ROOT',
};
/**
 * The arrows that close a loop, found by walking the flow from people and other starting points first. ELK gets
 * them reversed, so it sees no loop and lays the main flow out left to right; they are drawn the right way round.
 * In app -> ... -> notification -> user, the arrow back to the user is the one that loops.
 */
export function loopEdges(graph) {
  const out = new Map(graph.nodes.map((n) => [n.id, []]));
  const indeg = new Map(graph.nodes.map((n) => [n.id, 0]));
  graph.edges.forEach((e, i) => {
    if (!out.has(e.from) || !out.has(e.to) || e.from === e.to) return;
    out.get(e.from).push([e.to, i]);
    indeg.set(e.to, indeg.get(e.to) + 1);
  });
  const starts = [
    ...graph.nodes.filter((n) => n.kind === 'actor'),
    ...graph.nodes.filter((n) => n.kind !== 'actor' && indeg.get(n.id) === 0),
    ...graph.nodes,
  ];
  const state = new Map(); // id -> 1 on the current path, 2 done
  const back = new Set();
  for (const s of starts) {
    if (state.has(s.id)) continue;
    // Iterative DFS: [node, next out-edge index]
    const stack = [[s.id, 0]];
    state.set(s.id, 1);
    while (stack.length) {
      const top = stack[stack.length - 1];
      const edges = out.get(top[0]);
      if (top[1] >= edges.length) {
        state.set(top[0], 2);
        stack.pop();
        continue;
      }
      const [t, i] = edges[top[1]++];
      if (state.get(t) === 1) back.add(i);
      else if (!state.has(t)) { state.set(t, 1); stack.push([t, 0]); }
    }
  }
  return back;
}

const WRAP_OPTS = {
  'elk.layered.wrapping.strategy': 'MULTI_EDGE',
  'elk.layered.wrapping.additionalEdgeSpacing': '24',
  'elk.layered.wrapping.correctionFactor': '1.4',
};

const GROUP_OPTS = { 'elk.padding': '[top=46,left=26,bottom=26,right=26]' };

/**
 * graph: {nodes:[{id,label,kind,group}], edges:[{from,to,label}], groups:[{id,label}]}
 * Returns {nodes: Map id->{x,y,w,h,lines,size}, groups: Map id->{x,y,w,h,label}, edges: [{from,to,label,points:[[x,y]..], labelBox}]}
 */
export async function layout(graph, direction = 'RIGHT', wrapAspect = 0) {
  const boxes = new Map(graph.nodes.map((n) => [n.id, nodeBox(n)]));
  const used = new Set(graph.nodes.map((n) => n.group).filter(Boolean));
  const groupNodes = new Map();
  // A long process laid out left to right is cut into rows that fill a window of this width/height.
  // ELK will not cut a row at an arrow label, so when wrapping the labels are placed afterwards (placeLabels), and the
  // gap between steps is made wide enough to hold the widest one.
  const labelW = (e) => textWidth(e.label, SIZE.edge) + 8;
  const widest = Math.max(0, ...graph.edges.filter((e) => e.label).map(labelW));
  const wrap = wrapAspect > 0
    ? { ...WRAP_OPTS, 'elk.aspectRatio': String(wrapAspect), 'elk.layered.spacing.nodeNodeBetweenLayers': String(Math.max(64, widest + 32)) }
    : {};
  const root = { id: 'root', layoutOptions: { ...ROOT_OPTS, 'elk.direction': direction, ...wrap }, children: [], edges: [] };
  for (const g of graph.groups) {
    if (!used.has(g.id)) continue;
    const gn = { id: `g:${g.id}`, layoutOptions: GROUP_OPTS, children: [] };
    groupNodes.set(g.id, gn);
    root.children.push(gn);
  }
  for (const n of graph.nodes) {
    const b = boxes.get(n.id);
    const en = { id: `n:${n.id}`, width: b.w, height: b.h };
    (groupNodes.get(n.group) ?? root).children.push(en);
  }
  const back = loopEdges(graph);
  graph.edges.forEach((e, i) => {
    if (e.from === e.to || !boxes.has(e.from) || !boxes.has(e.to)) return;
    const labels = e.label && !wrapAspect ? [{ id: `l:${i}`, text: e.label, width: labelW(e), height: SIZE.edge * 1.25 + 4 }] : [];
    const [a, b] = back.has(i) ? [e.to, e.from] : [e.from, e.to];
    root.edges.push({ id: `e:${i}`, sources: [`n:${a}`], targets: [`n:${b}`], labels });
  });
  const out = await elk.layout(root);

  const nodes = new Map(), groups = new Map();
  const walk = (k) => {
    for (const c of k.children ?? []) {
      if (c.id.startsWith('g:')) {
        const id = c.id.slice(2);
        groups.set(id, { x: c.x, y: c.y, w: c.width, h: c.height, label: graph.groups.find((g) => g.id === id)?.label ?? id });
        walk(c);
      } else {
        const id = c.id.slice(2);
        nodes.set(id, { x: c.x, y: c.y, w: c.width, h: c.height, ...boxes.get(id) });
      }
    }
  };
  walk(out);
  const edges = [];
  const allEdges = [...(out.edges ?? [])];
  const collect = (k) => { for (const c of k.children ?? []) { allEdges.push(...(c.edges ?? [])); collect(c); } };
  collect(out);
  for (const le of allEdges) {
    const e = graph.edges[Number(le.id.slice(2))];
    const s = le.sections?.[0];
    if (!e || !s) continue;
    const points = [[s.startPoint.x, s.startPoint.y], ...(s.bendPoints ?? []).map((p) => [p.x, p.y]), [s.endPoint.x, s.endPoint.y]];
    if (back.has(Number(le.id.slice(2)))) points.reverse();
    const l = le.labels?.[0];
    edges.push({ from: e.from, to: e.to, label: e.label, points, labelBox: l ? { x: l.x, y: l.y, w: l.width, h: l.height } : null });
  }
  if (wrapAspect) placeLabels(edges, labelW);
  pinNodes(graph, nodes, groups, edges);
  return { nodes, groups, edges, width: out.width, height: out.height, direction, wrapped: wrapAspect > 0 };
}

/** Wrapped layout: each arrow label sits on the middle of its arrow's longest segment. */
function placeLabels(edges, labelW) {
  const h = SIZE.edge * 1.25 + 4;
  for (const e of edges) {
    if (!e.label) continue;
    let best = 0, len = -1;
    for (let i = 0; i + 1 < e.points.length; i++) {
      const [a, b] = [e.points[i], e.points[i + 1]];
      const l = Math.abs(b[0] - a[0]) + Math.abs(b[1] - a[1]);
      if (l > len) { len = l; best = i; }
    }
    const [a, b] = [e.points[best], e.points[best + 1]];
    const w = labelW(e);
    e.labelBox = { x: (a[0] + b[0]) / 2 - w / 2, y: (a[1] + b[1]) / 2 - h / 2, w, h };
  }
}

const GROUP_PAD = { top: 46, side: 26 };

/** Nodes the user moved stay where they were put. Their arrows go straight there with one bend. */
function pinNodes(graph, nodes, groups, edges) {
  const pinned = new Set();
  for (const n of graph.nodes) {
    const b = nodes.get(n.id);
    if (!n.pin || !b) continue;
    b.x = n.pin[0];
    b.y = n.pin[1];
    pinned.add(n.id);
  }
  if (!pinned.size) return;
  for (const e of edges) {
    if (!pinned.has(e.from) && !pinned.has(e.to)) continue;
    e.points = elbow(nodes.get(e.from), nodes.get(e.to));
    if (e.labelBox) {
      const [a, b] = e.points.length > 2 ? [e.points[1], e.points[2]] : [e.points[0], e.points[1]];
      const { w, h } = e.labelBox;
      e.labelBox = { x: (a[0] + b[0]) / 2 - w / 2, y: (a[1] + b[1]) / 2 - h / 2, w, h };
    }
  }
  // A group still holds its members.
  for (const n of graph.nodes) {
    const g = n.group && groups.get(n.group);
    if (!g || !pinned.has(n.id)) continue;
    const b = nodes.get(n.id);
    const x1 = Math.min(g.x, b.x - GROUP_PAD.side), y1 = Math.min(g.y, b.y - GROUP_PAD.top);
    const x2 = Math.max(g.x + g.w, b.x + b.w + GROUP_PAD.side), y2 = Math.max(g.y + g.h, b.y + b.h + GROUP_PAD.side);
    Object.assign(g, { x: x1, y: y1, w: x2 - x1, h: y2 - y1 });
  }
}

/** An arrow from box a to box b: out of the side facing b, one bend halfway, into the side facing a. */
export function elbow(a, b) {
  const ca = [a.x + a.w / 2, a.y + a.h / 2], cb = [b.x + b.w / 2, b.y + b.h / 2];
  const dx = cb[0] - ca[0], dy = cb[1] - ca[1];
  if (Math.abs(dx) >= Math.abs(dy)) {
    const sx = dx >= 0 ? a.x + a.w : a.x, ex = dx >= 0 ? b.x : b.x + b.w;
    const mx = (sx + ex) / 2;
    return [[sx, ca[1]], [mx, ca[1]], [mx, cb[1]], [ex, cb[1]]];
  }
  const sy = dy >= 0 ? a.y + a.h : a.y, ey = dy >= 0 ? b.y : b.y + b.h;
  const my = (sy + ey) / 2;
  return [[ca[0], sy], [ca[0], my], [cb[0], my], [cb[0], ey]];
}

let mode = 'RIGHT'; // 'RIGHT', 'DOWN' or 'WRAP' (left to right, cut into rows)
/**
 * Lays the graph out left to right, top to bottom, or left to right in rows (a long process), whichever fits the
 * window best. The way changes only when another one is much better (it moves everything), so the drawing stays put
 * as it grows.
 */
export async function layoutToFit(graph, viewW, viewH) {
  // The page never zooms in past 1.1 (fitView), so more than that is no gain.
  const zoom = (l) => Math.min(1.1, (viewW * 0.88) / Math.max(1, l.width), (viewH * 0.82) / Math.max(1, l.height));
  const run = (m) => (m === 'WRAP' ? layout(graph, 'RIGHT', (viewW * 0.88) / (viewH * 0.82)) : layout(graph, m));
  let a = await run(mode).catch(() => null);
  if (!a) {
    // The current way failed on this graph: plain left to right always works.
    mode = 'RIGHT';
    a = await run(mode);
  }
  if (graph.nodes.length < 5) return a;
  // The best other way, if it is much better than the current one.
  let best = null;
  for (const m of ['RIGHT', 'DOWN', 'WRAP']) {
    if (m === mode) continue;
    // Another way failing (ELK can refuse an option on some graphs) only means it is not used.
    const b = await run(m).catch(() => null);
    if (b && (!best || zoom(b) > zoom(best))) best = b;
  }
  if (!best || zoom(best) <= zoom(a) * 1.3) return a;
  mode = best.wrapped ? 'WRAP' : best.direction;
  return best;
}
