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
export async function layout(graph, direction = 'RIGHT', wrapAspect = 0, groupWiden = 0) {
  const boxes = new Map(graph.nodes.map((n) => [n.id, nodeBox(n)]));
  // Groups that exist and hold a node (a node naming an unknown group is in none).
  const known = new Set(graph.groups.map((g) => g.id));
  const used = new Set(graph.nodes.map((n) => n.group).filter((g) => g && known.has(g)));
  // A process in phases (see phases): each group is laid out and wrapped on its own, then the blocks are packed into
  // rows in process order (packBlocks). With INCLUDE_CHILDREN a group's steps all stay on one row. Any other graph
  // wraps as one piece. A group is wrapped towards rows as wide as the window, or wider (fewer rows): the better of
  // the two is kept.
  const order = wrapAspect > 0 ? phases(graph, boxes, used) : null;
  if (order && !groupWiden) {
    const [a, b] = await Promise.all([1, 3].map((f) => layout(graph, direction, wrapAspect, f)));
    const fit = (l) => Math.min(wrapAspect / l.width, 1 / l.height);
    return fit(b) > fit(a) ? b : a;
  }
  const groupNodes = new Map();
  // A long process laid out left to right is cut into rows that fill a window of this width/height.
  // ELK will not cut a row at an arrow label, so when wrapping the labels are placed afterwards (placeLabels), and the
  // gap between steps is made wide enough to hold the widest one.
  const labelW = (e) => textWidth(e.label, SIZE.edge) + 8;
  // By blocks, the labels on arrows between blocks are not in ELK's rows, so they do not widen the gaps.
  const blockOf = (id) => {
    const g = graph.nodes.find((n) => n.id === id)?.group;
    return g && used.has(g) ? `g:${g}` : `n:${id}`;
  };
  const widest = Math.max(0, ...graph.edges.filter((e) => e.label && (!order || blockOf(e.from) === blockOf(e.to))).map(labelW));
  const wrap = wrapAspect > 0
    ? { ...WRAP_OPTS, 'elk.aspectRatio': String(wrapAspect), 'elk.layered.spacing.nodeNodeBetweenLayers': String(Math.max(64, widest + 32)) }
    : {};
  const byBlock = !!order;
  if (byBlock) wrap['elk.hierarchyHandling'] = 'SEPARATE_CHILDREN';
  const groupOpts = byBlock
    ? { ...GROUP_OPTS, ...ROOT_OPTS, ...wrap, 'elk.direction': 'RIGHT', 'elk.aspectRatio': String(wrapAspect * groupWiden), ...GROUP_OPTS }
    : GROUP_OPTS;
  const root = { id: 'root', layoutOptions: { ...ROOT_OPTS, 'elk.direction': direction, ...wrap }, children: [], edges: [] };
  for (const g of graph.groups) {
    if (!used.has(g.id)) continue;
    const gn = { id: `g:${g.id}`, layoutOptions: groupOpts, children: [] };
    groupNodes.set(g.id, gn);
    root.children.push(gn);
  }
  for (const n of graph.nodes) {
    const b = boxes.get(n.id);
    const en = { id: `n:${n.id}`, width: b.w, height: b.h };
    (groupNodes.get(n.group) ?? root).children.push(en);
  }
  const back = loopEdges(graph);
  const groupIdOf = new Map(graph.nodes.map((n) => [n.id, groupNodes.has(n.group) ? n.group : null]));
  const block = (id) => (groupIdOf.get(id) ? `g:${groupIdOf.get(id)}` : `n:${id}`);
  graph.edges.forEach((e, i) => {
    if (e.from === e.to || !boxes.has(e.from) || !boxes.has(e.to)) return;
    const labels = e.label && !wrapAspect ? [{ id: `l:${i}`, text: e.label, width: labelW(e), height: SIZE.edge * 1.25 + 4 }] : [];
    const [a, b] = back.has(i) ? [e.to, e.from] : [e.from, e.to];
    if (byBlock) {
      // Groups laid out on their own: an arrow between two blocks (groups or loose nodes) goes to ELK as a link
      // between the blocks, so the phases follow the process. The arrow itself is routed afterwards (across).
      const [ba, bb] = [block(a), block(b)];
      if (ba !== bb) {
        const id = `p:${ba}>${bb}`;
        if (!root.edges.some((x) => x.id === id)) root.edges.push({ id, sources: [ba], targets: [bb], labels: [] });
        return;
      }
    }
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
  const groupOf = new Map(graph.nodes.map((n) => [n.id, n.group && groups.get(n.group)]));
  const done = new Set();
  for (const le of allEdges) {
    if (!le.id.startsWith('e:')) continue;
    const e = graph.edges[Number(le.id.slice(2))];
    if (!e) continue;
    done.add(Number(le.id.slice(2)));
    let points = edgePoints(le.sections);
    if (points && back.has(Number(le.id.slice(2)))) points.reverse();
    // Groups laid out on their own: ELK leaves the arrows between them unrouted.
    if (!points && nodes.has(e.from) && nodes.has(e.to)) {
      const [a, b] = [nodes.get(e.from), nodes.get(e.to)];
      points = across(a, b, groupOf.get(e.from) || a, groupOf.get(e.to) || b);
    }
    if (!points) continue;
    const l = le.labels?.[0];
    edges.push({ from: e.from, to: e.to, label: e.label, points, labelBox: l ? { x: l.x, y: l.y, w: l.width, h: l.height } : null });
  }
  // ELK lays the blocks side by side however many there are: they are packed into rows here, in process order, like
  // words into lines.
  let { width, height } = out;
  let blockBoxes = [];
  if (byBlock) ({ width, height, blockBoxes } = packBlocks(graph, nodes, groups, edges, wrapAspect, order));
  // Arrows between blocks, given to ELK only as links between the blocks.
  const inGraph = graph.edges.filter((e) => e.from !== e.to && nodes.has(e.from) && nodes.has(e.to));
  const degree = (id) => inGraph.filter((e) => e.from === id || e.to === id).length;
  const side = (id) => !groupOf.get(id) && degree(id) === 1;
  // A step with an arrow on to the next step (or in from the one before) besides the one to a side note.
  const hasNext = (id) => inGraph.some((e) => e.from === id && !side(e.to));
  const hasPrev = (id) => inGraph.some((e) => e.to === id && !side(e.from));
  graph.edges.forEach((e, i) => {
    if (done.has(i) || e.from === e.to || !nodes.has(e.from) || !nodes.has(e.to)) return;
    const [a, b] = [nodes.get(e.from), nodes.get(e.to)];
    const [ga, gb] = [groupOf.get(e.from) || a, groupOf.get(e.to) || b];
    let points;
    const members = (id) => graph.nodes.filter((n) => groupOf.get(n.id) === groupOf.get(id)).map((n) => nodes.get(n.id)).filter(Boolean);
    if (side(e.to) && groupOf.get(e.from) && hasNext(e.from)) points = lane(a, ga, b, members(e.from));
    else if (side(e.from) && groupOf.get(e.to) && hasPrev(e.to)) points = lane(b, gb, a, members(e.to)).reverse();
    else points = across(a, b, ga, gb, blockBoxes);
    edges.push({ from: e.from, to: e.to, label: e.label, points, labelBox: null });
  });
  if (wrapAspect) placeLabels(edges, labelW);
  // Arrows routed here can run outside the blocks: the size covers them.
  if (byBlock) ({ width, height } = fitBounds(nodes, groups, edges));
  pinNodes(graph, nodes, groups, edges);
  return { nodes, groups, edges, width, height, direction, wrapped: wrapAspect > 0 };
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

const GUTTER = 18;
const BLOCK_GAP = 72;

/**
 * A process in phases: its steps (every node but side notes) follow one another in one chain with no loop, the chain
 * passes through each group in one go, and it touches a group. A side note is a node in no group with a single arrow
 * (a database a step writes to, an actor who starts it). Returns the blocks (`g:<group>` for a group, `n:<id>` for a
 * node in no group) in the order they are drawn, side notes next to their step's block, or null.
 */
export function phases(graph, boxes, used) {
  if (!used.size) return null;
  const groupOf = new Map(graph.nodes.map((n) => [n.id, n.group && used.has(n.group) ? n.group : null]));
  const links = graph.edges.filter((e) => e.from !== e.to && boxes.has(e.from) && boxes.has(e.to));
  const degree = new Map();
  for (const e of links) for (const id of [e.from, e.to]) degree.set(id, (degree.get(id) ?? 0) + 1);
  const side = (id) => !groupOf.get(id) && degree.get(id) === 1;
  const block = (id) => (groupOf.get(id) ? `g:${groupOf.get(id)}` : `n:${id}`);
  const next = new Map(), prev = new Map();
  for (const e of links) {
    if (side(e.from) || side(e.to)) continue;
    if (next.has(e.from) || prev.has(e.to)) return null;
    next.set(e.from, e.to);
    prev.set(e.to, e.from);
  }
  const chained = [...new Set([...next.keys(), ...prev.keys()])];
  const starts = chained.filter((id) => !prev.has(id));
  if (starts.length !== 1) return null; // a loop, or more than one chain
  const steps = [];
  for (let id = starts[0]; id !== undefined; id = next.get(id)) steps.push(id);
  if (steps.length !== chained.length || !steps.some((id) => groupOf.get(id))) return null;
  const order = [];
  for (const id of steps) {
    const b = block(id);
    if (order[order.length - 1] === b) continue;
    if (order.includes(b)) return null; // the chain leaves a group and comes back
    order.push(b);
  }
  // Side notes beside their step's block: before it for an arrow into the step, after it for one out of it.
  for (const e of links) {
    if (side(e.from) && !side(e.to) && order.includes(block(e.to))) order.splice(order.indexOf(block(e.to)), 0, block(e.from));
    else if (side(e.to) && !side(e.from) && order.includes(block(e.from))) order.splice(order.indexOf(block(e.from)) + 1, 0, block(e.to));
  }
  // Anything else (a node with no arrows, two side notes joined to each other) goes at the end.
  for (const n of graph.nodes) if (boxes.has(n.id) && !order.includes(block(n.id))) order.push(block(n.id));
  return order;
}

/**
 * Packs the blocks (groups, and nodes in no group) into rows, in the order their first node was added, choosing the
 * row width that fills a window of width/height `aspect` best. Moves the nodes, groups and arrows inside each block.
 * Returns the new size and the block boxes.
 */
function packBlocks(graph, nodes, groups, edges, aspect, order) {
  const blocks = [];
  const keyOf = new Map();
  for (const n of graph.nodes) {
    if (!nodes.has(n.id)) continue;
    const key = n.group && groups.has(n.group) ? `g:${n.group}` : `n:${n.id}`;
    keyOf.set(n.id, key);
    let b = blocks.find((x) => x.key === key);
    if (!b) {
      const box = key.startsWith('g:') ? groups.get(n.group) : nodes.get(n.id);
      b = { key, box, x0: box.x, y0: box.y, w: box.w, h: box.h, members: [] };
      blocks.push(b);
    }
    b.members.push(n.id);
  }
  blocks.sort((p, q) => order.indexOf(p.key) - order.indexOf(q.key));
  const pack = (limit) => {
    let x = 0, y = 0, rowH = 0, w = 0;
    const at = [];
    for (const b of blocks) {
      if (x > 0 && x + b.w > limit) { y += rowH + BLOCK_GAP; x = 0; rowH = 0; }
      at.push([x, y]);
      x += b.w + BLOCK_GAP;
      rowH = Math.max(rowH, b.h);
      w = Math.max(w, x - BLOCK_GAP);
    }
    return { at, w, h: y + rowH };
  };
  const widest = Math.max(...blocks.map((b) => b.w));
  const total = blocks.reduce((a, b) => a + b.w + BLOCK_GAP, 0);
  let best = null;
  for (let limit = widest; limit <= total + 1; limit += Math.max(40, (total - widest) / 40)) {
    const p = pack(limit);
    const score = Math.min(aspect / p.w, 1 / p.h);
    if (!best || score > best.score + 1e-9) best = { ...p, score };
  }
  blocks.forEach((b, i) => {
    const [dx, dy] = [best.at[i][0] - b.x0, best.at[i][1] - b.y0];
    const members = new Set(b.members);
    for (const id of members) { const n = nodes.get(id); n.x += dx; n.y += dy; }
    if (b.key.startsWith('g:')) { const g = b.box; g.x += dx; g.y += dy; }
    for (const e of edges) {
      if (!members.has(e.from) || !members.has(e.to)) continue;
      e.points = e.points.map(([x, y]) => [x + dx, y + dy]);
      if (e.labelBox) e.labelBox = { ...e.labelBox, x: e.labelBox.x + dx, y: e.labelBox.y + dy };
    }
  });
  const blockBoxes = blocks.map((b) => (b.key.startsWith('g:') ? b.box : nodes.get(b.members[0])));
  return { width: best.w, height: best.h, blockBoxes };
}

/**
 * An arrow between a step in the middle of a process and a side note outside its group, from the step to the note.
 * The step's sides are taken by the arrows of the process, so it leaves from the bottom of a step on the group's
 * bottom row (the top, on its top row; from a middle row, into the gap below the row), runs to the side of the group
 * nearer the note, along it, and into the note's near side. A note above or below the group: into its near end.
 * `members`: the boxes of the steps in the group.
 */
export function lane(step, group, note, members) {
  const bottom = Math.max(...members.map((m) => m.y + m.h)), top = Math.min(...members.map((m) => m.y));
  const onBottom = step.y + step.h >= bottom - 1, onTop = step.y <= top + 1;
  const sx = step.x + step.w / 2, nx = note.x + note.w / 2, nmid = note.y + note.h / 2;
  const noteBelow = nmid >= step.y + step.h / 2;
  let sy, ly;
  if (onBottom && (noteBelow || !onTop)) [sy, ly] = [step.y + step.h, group.y + group.h + 2 * GUTTER];
  else if (onTop) [sy, ly] = [step.y, group.y - 2 * GUTTER];
  else {
    // A middle row: the gap below it, above the middle, where the arrow on to the next row runs.
    sy = step.y + step.h;
    ly = sy + (Math.min(...members.filter((m) => m.y >= sy).map((m) => m.y)) - sy) * 0.3;
  }
  const start = [[sx, sy], [sx, ly]];
  // A note beside the group: down (or up) the side of the group, into the note's near side.
  if (note.x >= group.x + group.w || note.x + note.w <= group.x) {
    const right = note.x >= group.x + group.w;
    const ex = right ? group.x + group.w + 2 * GUTTER : group.x - 2 * GUTTER;
    return [...start, [ex, ly], [ex, nmid], [right ? note.x : note.x + note.w, nmid]];
  }
  // Above or below it, with the lane between the group and the note: along the lane and into the note's near end.
  const below = note.y >= group.y + group.h;
  if (below ? ly >= group.y + group.h && note.y >= ly : ly <= group.y && note.y + note.h <= ly) {
    return [...start, [nx, ly], [nx, below ? note.y : note.y + note.h]];
  }
  // The lane on the far side (or inside the group): round the side of the group nearer the note, then into its end.
  const ex = nx >= group.x + group.w / 2 ? group.x + group.w + 2 * GUTTER : group.x - 2 * GUTTER;
  const ty = below ? note.y - GUTTER : note.y + note.h + GUTTER;
  return [...start, [ex, ly], [ex, ty], [nx, ty], [nx, below ? note.y : note.y + note.h]];
}

/**
 * The size of a layout made by blocks, with everything moved so that nothing is left of or above 0.
 */
function fitBounds(nodes, groups, edges) {
  const xs = [], ys = [];
  for (const b of [...nodes.values(), ...groups.values()]) { xs.push(b.x, b.x + b.w); ys.push(b.y, b.y + b.h); }
  for (const e of edges) {
    for (const [x, y] of e.points) { xs.push(x); ys.push(y); }
    if (e.labelBox) { xs.push(e.labelBox.x, e.labelBox.x + e.labelBox.w); ys.push(e.labelBox.y, e.labelBox.y + e.labelBox.h); }
  }
  const [x0, y0] = [Math.min(...xs), Math.min(...ys)];
  for (const b of [...nodes.values(), ...groups.values()]) { b.x -= x0; b.y -= y0; }
  for (const e of edges) {
    e.points = e.points.map(([x, y]) => [x - x0, y - y0]);
    if (e.labelBox) e.labelBox = { ...e.labelBox, x: e.labelBox.x - x0, y: e.labelBox.y - y0 };
  }
  return { width: Math.max(...xs) - x0, height: Math.max(...ys) - y0 };
}

/**
 * An arrow between two groups laid out on their own (or a group and a loose node). `a`, `b`: the two shapes. `ga`,
 * `gb`: the boxes around them (their groups, or the shapes themselves). Next to each other on a row: straight across
 * the gap. On a later row: out of a's right side, down the gap right of a's box, left along the gap above b's box,
 * down left of it and into b's left side, the way wrapped rows read. Anything else: one elbow.
 */
export function across(a, b, ga, gb, others = []) {
  const ay = a.y + a.h / 2, by = b.y + b.h / 2;
  const sameRow = gb.y < ga.y + ga.h && ga.y < gb.y + gb.h;
  if (sameRow && gb.x >= ga.x + ga.w) {
    // Another block in between: over the top of the row instead of through it.
    const between = others.some((o) => o !== ga && o !== gb && o.x >= ga.x + ga.w && o.x + o.w <= gb.x && o.y < ga.y + ga.h && ga.y < o.y + o.h);
    if (between) {
      const rx = ga.x + ga.w + GUTTER, ty = Math.min(ga.y, gb.y, ...others.filter((o) => o.x >= ga.x && o.x <= gb.x && o.y < ga.y + ga.h && ga.y < o.y + o.h).map((o) => o.y)) - GUTTER, lx = gb.x - GUTTER;
      return [[a.x + a.w, ay], [rx, ay], [rx, ty], [lx, ty], [lx, by], [b.x, by]];
    }
    // Bend one gutter before b's block, like the arrows on to a later row, which keeps the middle of the gap for
    // side-note lanes.
    const mx = Math.max(ga.x + ga.w + GUTTER, gb.x - GUTTER);
    return [[a.x + a.w, ay], [mx, ay], [mx, by], [b.x, by]];
  }
  if (gb.y >= ga.y + ga.h) {
    const rx = ga.x + ga.w + GUTTER, gy = gb.y - GUTTER, lx = gb.x - GUTTER;
    return [[a.x + a.w, ay], [rx, ay], [rx, gy], [lx, gy], [lx, by], [b.x, by]];
  }
  return elbow(a, b);
}

/**
 * An edge's points. An edge that leaves a group laid out on its own comes back in sections (inside the group, then
 * outside it), chained by incomingSections / outgoingSections: they are joined into one path.
 */
export function edgePoints(sections) {
  if (!sections?.length) return null;
  const byId = new Map(sections.map((s) => [s.id, s]));
  let s = sections.find((x) => !x.incomingSections?.length) ?? sections[0];
  const pts = [];
  const seen = new Set();
  while (s && !seen.has(s.id)) {
    seen.add(s.id);
    for (const p of [s.startPoint, ...(s.bendPoints ?? []), s.endPoint]) {
      const last = pts[pts.length - 1];
      if (!last || Math.abs(last[0] - p.x) > 0.5 || Math.abs(last[1] - p.y) > 0.5) pts.push([p.x, p.y]);
    }
    s = byId.get(s.outgoingSections?.[0]);
  }
  return pts.length >= 2 ? pts : null;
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
