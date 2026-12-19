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
  // In a loop, the arrow that goes back to something said earlier is the one drawn backwards.
  'elk.layered.cycleBreaking.strategy': 'MODEL_ORDER',
  'elk.layered.nodePlacement.strategy': 'BRANDES_KOEPF',
  'elk.edgeLabels.placement': 'CENTER',
  'elk.json.shapeCoords': 'ROOT',
  'elk.json.edgeCoords': 'ROOT',
};
const GROUP_OPTS = { 'elk.padding': '[top=46,left=26,bottom=26,right=26]' };

/**
 * graph: {nodes:[{id,label,kind,group}], edges:[{from,to,label}], groups:[{id,label}]}
 * Returns {nodes: Map id->{x,y,w,h,lines,size}, groups: Map id->{x,y,w,h,label}, edges: [{from,to,label,points:[[x,y]..], labelBox}]}
 */
export async function layout(graph, direction = 'RIGHT') {
  const boxes = new Map(graph.nodes.map((n) => [n.id, nodeBox(n)]));
  const used = new Set(graph.nodes.map((n) => n.group).filter(Boolean));
  const groupNodes = new Map();
  const root = { id: 'root', layoutOptions: { ...ROOT_OPTS, 'elk.direction': direction }, children: [], edges: [] };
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
  graph.edges.forEach((e, i) => {
    if (e.from === e.to || !boxes.has(e.from) || !boxes.has(e.to)) return;
    const labels = e.label ? [{ id: `l:${i}`, text: e.label, width: textWidth(e.label, SIZE.edge) + 8, height: SIZE.edge * 1.25 + 4 }] : [];
    root.edges.push({ id: `e:${i}`, sources: [`n:${e.from}`], targets: [`n:${e.to}`], labels });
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
    const l = le.labels?.[0];
    edges.push({ from: e.from, to: e.to, label: e.label, points, labelBox: l ? { x: l.x, y: l.y, w: l.width, h: l.height } : null });
  }
  return { nodes, groups, edges, width: out.width, height: out.height, direction };
}

let direction = 'RIGHT';
/**
 * Lays the graph out left-to-right or top-to-bottom, whichever fits the window better. The direction changes only
 * when the other one is much better (it moves everything), so the drawing stays put as it grows.
 */
export async function layoutToFit(graph, viewW, viewH) {
  const zoom = (l) => Math.min((viewW * 0.88) / Math.max(1, l.width), (viewH * 0.82) / Math.max(1, l.height));
  const a = await layout(graph, direction);
  if (graph.nodes.length < 5) return a;
  const b = await layout(graph, direction === 'RIGHT' ? 'DOWN' : 'RIGHT');
  if (zoom(b) > zoom(a) * 1.3) {
    direction = b.direction;
    return b;
  }
  return a;
}
