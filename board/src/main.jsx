// Robin's board: robind pushes the diagram as a graph over a WebSocket; this page lays it out with ELK and draws it
// with Excalidraw. Each rendered revision is acknowledged with a timestamp so robind can measure speech end -> drawn.
import { useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Excalidraw, CaptureUpdateAction, restoreElements, serializeAsJSON } from '@excalidraw/excalidraw';
import '@excalidraw/excalidraw/index.css';
import { layoutToFit } from './layout.js';
import { PREFIX, buildElements, bounds, ids, isRobin, tween } from './scene.js';
import { normalizeCallout, normalizeCode, normalizePoint } from './code.js';
import { Callout, CodePanel, Ring, panelCss } from './panel.jsx';

const TWEEN_MS = 280;
const SAVE_DEBOUNCE_MS = 800;
const USER_VIEW_HOLD_MS = 15000;
const EDIT_DEBOUNCE_MS = 300;
const FRAME_WAIT_MS = 250; // a page that is covered may get no frames
const KEY_STEP = 5; // how far an arrow key with Shift moves a shape
const MAX_LABEL = 48; // as robind cuts it (graph.rs)
const MAX_SCENE = 60 * 2 ** 20; // robind takes messages up to 64 MB

const base = new URL('.', location.href);
let api = null;
let ws = null;
// Excalidraw may remount the status pill: the text lives here so a remount shows the current one.
let statusText = 'Connecting';
let setStatusView = () => {};
const setStatus = (t) => { statusText = t; setStatusView(t); };
// The callout and the code panel a lesson shows (App sets these).
let showCallout = () => {};
let showPoint = () => {};
let showCode = () => {};

let latest = null; // {rev, graph} not yet drawn
let busy = false;
// id -> Robin element as last written to the scene. Always copies: Excalidraw changes the elements of the scene in place.
let shown = new Map();
let written = 0; // sceneVersion() after that
let userViewAt = 0;
let saveTimer = null;
let editTimer = null;
// Edits sent to robind and not yet in the graph it sends back: applied here meanwhile, so a redraw that was
// already on its way does not undo them. Key of the target -> {target, pin?, label?, deleted?}, the target being
// {id} (a node), {from, to} (an arrow), {group} or {title: true}.
const localEdits = new Map();
const edgeOf = new Map(); // element id of an arrow or its label -> {from, to}
let lastSaved = '';
let savedRev = 0; // the revision of the scene sent last
let drawnRev = 0; // the revision Robin's elements are of
let goal = null; // Robin's elements where the running animation takes them
// robind's scene comes first on every connection. Until it is taken in, this page draws and sends nothing.
let loaded = true;
let heard = true; // it came
let scenes = []; // scenes from robind that are not taken in yet, oldest first
let sceneTimer = null;
let wanted = false; // robind waits for the scene, to save it
const gone = new Map(); // what the user added and deleted again, here or in another tab: id -> version

/** False when there is no connection. */
const send = (m) => {
  if (ws?.readyState !== WebSocket.OPEN) return false;
  ws.send(JSON.stringify(m));
  return true;
};
/** The next frame. A hidden page gets none, and still has to draw: robind saves what it sends. */
const frame = () => new Promise((r) => {
  if (document.hidden) { setTimeout(r, 0); return; }
  requestAnimationFrame(() => r());
  setTimeout(r, FRAME_WAIT_MS);
});
/** The drawing's width: the window's, less the code panel while it is open. */
const paneWidth = () => document.getElementById('robin-board')?.clientWidth || window.innerWidth;

function scheduleSave() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(sendScene, SAVE_DEBOUNCE_MS);
}

/** Sends the scene when it changed, or in any case when robind `asked` for it. */
function sendScene(asked = false) {
  if (!api || !loaded) return;
  const all = api.getSceneElementsIncludingDeleted();
  for (const e of all) {
    if (isRobin(e)) continue;
    if (e.isDeleted) gone.set(e.id, Math.max(e.version, gone.get(e.id) ?? 0));
    else gone.delete(e.id);
  }
  // While Robin draws, a new shape is still faint.
  const elements = goal ? withOthers(goal) : busy || latest ? all.map((e) => (isRobin(e) ? { ...e, opacity: 100 } : e)) : all;
  const scene = (files) => serializeAsJSON(elements, api.getAppState(), files, 'local');
  let data = scene(api.getFiles());
  if (data.length > MAX_SCENE) {
    setStatus('Images too large to save');
    data = scene({});
  }
  if (!asked && data === lastSaved && drawnRev === savedRev) return;
  const m = { type: 'scene', rev: drawnRev, gone: Object.fromEntries(gone), data };
  if (send(asked ? { ...m, asked } : m)) [lastSaved, savedRev] = [data, drawnRev];
}

/** robind asked for the scene: it gets it once everything is drawn. */
function answerSave() {
  if (!wanted || !api || !loaded || busy || latest) return;
  const before = editsSent;
  findEdits();
  // With an edit robind sends one more graph: it gets that scene as well.
  wanted = editsSent > before;
  sendScene(true);
}

/** Takes in the scenes from robind, once the user's hands are off the board (or `force`). */
function takeScenes(force = false) {
  clearTimeout(sceneTimer);
  if (!scenes.length) return;
  if (!api || api.getAppState().isLoading || (userBusy() && !force)) {
    sceneTimer = setTimeout(takeScenes, 100);
    return;
  }
  for (const m of scenes) {
    try { mergeScene(m); } catch (e) { console.error('robin board: scene not read', e); }
  }
  scenes = [];
  if (heard && !loaded) {
    loaded = true;
    // What was made without a connection is not on robind's side yet.
    scheduleSave();
  }
  draw();
  answerSave();
}

const byIndex = (a, b) => ((a.index ?? '') < (b.index ?? '') ? -1 : (a.index ?? '') > (b.index ?? '') ? 1 : a.id < b.id ? -1 : 1);
/** Of two versions of an element every tab keeps the same one. */
const newer = (a, b) => a.version > b.version
  || (a.version === b.version && (a.isDeleted === b.isDeleted ? a.versionNonce < b.versionNonce : b.isDeleted));

/**
 * Takes in the scene of a page that was open before, or of another tab. Robin's shapes come from the graph, so only an
 * empty page takes them from here. What the user added is joined: the newer version of each element stays.
 */
function mergeScene({ data, rev = 0, gone: goneThere = {} }) {
  if (!data) return;
  const { elements, appState, files = {} } = JSON.parse(data);
  const there = restoreElements(elements, null, { refreshDimensions: false, repairBindings: false });
  const here = api.getSceneElementsIncludingDeleted();
  const fresh = !shown.size && !busy;
  let changed = fresh;
  const mine = new Map(); // id -> {el, behind}: what the user added, and whether it is behind Robin's shapes
  const own = (list, take) => {
    const first = list.findIndex(isRobin);
    list.forEach((el, i) => { if (!isRobin(el)) take(el, i < first); });
  };
  own(here, (el, behind) => mine.set(el.id, { el, behind }));
  own(there, (el, behind) => {
    // robind has a label from the page where it was typed.
    if (inRobins(el) && !inFrame(el)) return;
    const was = mine.get(el.id)?.el;
    if (was ? !newer(el, was) : gone.get(el.id) >= el.version) return;
    mine.set(el.id, { el, behind });
    changed = true;
  });
  for (const [id, version] of Object.entries(goneThere)) {
    const was = mine.get(id);
    if (was && was.el.version >= version) continue;
    gone.set(id, Math.max(version, gone.get(id) ?? 0));
    if (!was || was.el.isDeleted) continue;
    mine.set(id, { ...was, el: { ...was.el, isDeleted: true, version } });
    changed = true;
  }
  if (changed) {
    const robins = (fresh ? there : here).filter(isRobin);
    const part = (b) => [...mine.values()].filter((m) => m.behind === b).map((m) => m.el).sort(byIndex);
    const all = [...part(true), ...robins.map((e) => ({ ...e, index: undefined })), ...part(false)];
    if (fresh) {
      shown = new Map(robins.map((e) => [e.id, { ...e }]));
      drawnRev = rev;
    }
    api.updateScene({ elements: all, appState: fresh ? { ...appState, ...fitView(all, true) } : undefined, captureUpdate: CaptureUpdateAction.NEVER });
  }
  const has = api.getFiles();
  const more = Object.values(files).filter((f) => !has[f.id]);
  if (more.length) api.addFiles(more);
}

/** The page is going away or hidden: what robind does not have yet is sent now. */
function sendNow(closing = false) {
  if (!api) return;
  if (closing) {
    takeScenes(true);
    // Text that is being typed becomes a part of the scene.
    if (api.getAppState().editingTextElement) document.activeElement?.blur();
  }
  if (atPointerDown.size) findMoves(pointerDown);
  findEdits(true);
  clearTimeout(saveTimer);
  sendScene();
}

/** A text the user typed into one of Robin's shapes. */
const inRobins = (e) => !isRobin(e) && e.type === 'text' && Boolean(e.containerId?.startsWith(PREFIX));
const inFrame = (e) => e.containerId.startsWith('rb-g-');
const labelled = new Map(); // id of such a text -> the label robind got from it

const plain = (t) => String(t ?? '').replace(/\s+/g, ' ').trim();
const cut = (label) => [...label].slice(0, MAX_LABEL).join('').trim();

/**
 * Finds what the user changed on Robin's shapes since Robin drew them: a label or the title edited, a shape, an arrow, a
 * group or the title deleted, a deletion undone, a shape moved with the keys or by an undo (findMoves finds drags), a
 * label typed on an arrow that had none.
 * robind keeps the change (moved shapes stay put, edited labels stay) and tells the model.
 */
function findEdits(force = false) {
  if ((busy && !force) || !api) return;
  const aim = new Map(goal?.map((e) => [e.id, e]));
  const now = new Map(api.getSceneElementsIncludingDeleted().map((e) => [e.id, e]));
  const gone = (id) => { const el = now.get(id); return !el || el.isDeleted; };
  const labelOf = (el) => (!el || el.isDeleted ? '' : cut(plain(el.originalText ?? el.text)));
  for (const [id, was] of shown) {
    const el = now.get(id);
    const label = labelOf(el);
    const relabelled = label !== labelOf(was);
    const node = id.startsWith('rb-n-');
    const title = id === ids.title();
    if (node || title || id.startsWith('rb-g-')) {
      const target = title ? { title: true } : node ? { id: id.slice(5) } : { group: id.slice(5) };
      if (gone(id) !== was.isDeleted) edit(target, { deleted: gone(id) });
      if (gone(id)) {
        shown.set(id, { ...was, isDeleted: true });
        continue;
      }
      if (title && relabelled && !was.isDeleted) edit(target, { label });
      const still = !pointerDown && !atPointerDown.size && el.width === was.width && el.height === was.height;
      // A shape that is back goes where it was.
      const moved = node && still && !was.isDeleted && (Math.abs(el.x - was.x) > 0.5 || Math.abs(el.y - was.y) > 0.5);
      if (moved) {
        // A step with the keys while the shape is on its way counts from where it goes.
        const [dx, dy, to] = [el.x - was.x, el.y - was.y, aim.get(id)];
        const step = to && Math.max(Math.abs(dx), Math.abs(dy)) <= KEY_STEP;
        edit(target, { x: Math.round(step ? to.x + dx : el.x), y: Math.round(step ? to.y + dy : el.y) });
      }
      if (was.isDeleted || (title && relabelled) || moved) shown.set(id, { ...el });
    } else if (id.startsWith('rb-nt-')) {
      if (label && relabelled) {
        edit({ id: id.slice(6) }, { label });
        shown.set(id, { ...el });
      }
    } else if (id.startsWith('rb-gt-')) {
      const group = id.slice(6);
      // The name goes with its group.
      if (!relabelled || gone(ids.group(group))) continue;
      edit({ group }, { label });
      shown.set(id, gone(id) ? { ...was, isDeleted: true } : { ...el });
    } else if (edgeOf.has(id)) {
      const undone = was.isDeleted && !gone(id);
      if (was.isDeleted && !undone) continue;
      const { from, to } = edgeOf.get(id);
      const arrow = ids.edge(from, to);
      // An arrow goes with its shapes, and a label with its arrow.
      if (gone(ids.node(from)) || gone(ids.node(to)) || (id !== arrow && gone(arrow))) continue;
      if (id === arrow) {
        if (gone(id) || undone) edit({ from, to }, { deleted: !undone });
      } else if (relabelled || undone) edit({ from, to }, { label });
      else continue;
      shown.set(id, gone(id) ? { ...was, isDeleted: true } : { ...el });
    }
  }
  const typing = api.getAppState().editingTextElement?.id;
  for (const el of now.values()) {
    if (!inRobins(el) || inFrame(el) || el.id === typing || gone(el.containerId)) continue;
    const edge = edgeOf.get(el.containerId);
    const label = labelOf(el);
    if (label === (labelled.get(el.id) ?? '') || (!edge && !label)) continue;
    edit(edge ? { from: edge.from, to: edge.to } : { id: el.containerId.slice(5) }, { label });
    labelled.set(el.id, label);
  }
}

let editsSent = 0;
function edit(target, e) {
  editsSent++;
  goal = null; // it is without this edit
  send({ type: 'edit', ...target, ...e });
  const key = JSON.stringify(target);
  const l = { ...localEdits.get(key), target };
  if (e.deleted !== undefined) l.deleted = e.deleted;
  if (e.label !== undefined) l.label = e.label;
  if (e.x !== undefined) l.pin = [e.x, e.y];
  localEdits.set(key, l);
}

/** Sends the edits robind has not confirmed again: they may have been lost with the connection. */
function resendEdits() {
  for (const { target, label, pin, deleted } of localEdits.values()) {
    if (deleted === false) send({ type: 'edit', ...target, deleted }); // before its label
    if (label !== undefined) send({ type: 'edit', ...target, label });
    if (pin) send({ type: 'edit', ...target, x: pin[0], y: pin[1] });
    if (deleted) send({ type: 'edit', ...target, deleted });
  }
}

const nodeKey = (id) => JSON.stringify({ id });
const groupKey = (group) => JSON.stringify({ group });
const titleKey = JSON.stringify({ title: true });
const edgeKey = ({ from, to }) => JSON.stringify({ from, to });

/** Forgets the user's edits that `graph` confirms. Every graph is checked as it arrives: the next may replace it
 * before it is drawn. */
function confirmEdits(graph) {
  const byKey = new Map([
    ...graph.nodes.map((n) => [nodeKey(n.id), n]),
    ...graph.edges.map((e) => [edgeKey(e), e]),
    ...graph.groups.map((g) => [groupKey(g.id), g]),
    ...(graph.title ? [[titleKey, { label: graph.title }]] : []),
  ]);
  for (const [key, l] of localEdits) {
    const n = byKey.get(key);
    // Put back, and still on its way. An arrow comes only between shapes that are there.
    const coming = l.deleted === false && (!l.target.from || (byKey.has(nodeKey(l.target.from)) && byKey.has(nodeKey(l.target.to))));
    // Gone from the graph: deleted, or there is nothing left to edit.
    const done = !n || (!l.deleted && (l.label === undefined || (n.label ?? '') === l.label) && (!l.pin || (n.pin?.[0] === l.pin[0] && n.pin?.[1] === l.pin[1])));
    if (done && (n || !coming)) localEdits.delete(key);
  }
}

/** The graph with the user's edits that robind has not confirmed yet. */
function withLocalEdits(graph) {
  if (!localEdits.size) return graph;
  const gone = (key) => localEdits.get(key)?.deleted;
  const edited = (key, n) => {
    const l = localEdits.get(key);
    return l ? { ...n, ...(l.label !== undefined ? { label: l.label } : {}), ...(l.pin ? { pin: l.pin } : {}) } : n;
  };
  return {
    ...graph,
    title: gone(titleKey) ? null : edited(titleKey, { label: graph.title }).label,
    groups: graph.groups.filter((g) => !gone(groupKey(g.id))).map((g) => edited(groupKey(g.id), g)),
    nodes: graph.nodes.filter((n) => !gone(nodeKey(n.id))).map((n) => edited(nodeKey(n.id), n)),
    edges: graph.edges.filter((e) => !gone(edgeKey(e)) && !gone(nodeKey(e.from)) && !gone(nodeKey(e.to))).map((e) => edited(edgeKey(e), e)),
  };
}

/** Zoom and scroll so the whole drawing fits, unless the user moved the view recently (or `force`). */
function fitView(els, force = false) {
  if (!force && Date.now() - userViewAt < USER_VIEW_HOLD_MS) return {};
  const b = bounds(els);
  if (!b) return {};
  const w = paneWidth(), h = window.innerHeight - 70;
  const zoom = Math.max(0.3, Math.min(1.1, (w * 0.88) / b.w, (h * 0.82) / b.h));
  return { zoom: { value: zoom }, scrollX: w / (2 * zoom) - (b.x + b.w / 2), scrollY: (h / 2 + 50) / zoom - (b.y + b.h / 2) };
}

let pointerDown = false;
let atPointerDown = new Map(); // Robin's shapes -> [x, y] when the pointer went down

/** Positions of Robin's shapes before and after a drag: what the user moved is kept where they put it. */
function shapePositions() {
  return new Map(api.getSceneElements().filter((e) => e.id.startsWith('rb-n-')).map((e) => [e.id, [e.x, e.y]]));
}
/** `held`: the button may still be down, so the rest of the drag is found when it goes up. */
function findMoves(held = false) {
  if (!api) return;
  const now = new Map(api.getSceneElements().filter((e) => e.id.startsWith('rb-n-')).map((e) => [e.id, e]));
  for (const [id, [x, y]] of atPointerDown) {
    const el = now.get(id);
    if (!el || (Math.abs(el.x - x) <= 1 && Math.abs(el.y - y) <= 1)) continue;
    edit({ id: id.slice(5) }, { x: Math.round(el.x), y: Math.round(el.y) });
    if (shown.has(id)) shown.set(id, { ...shown.get(id), x: el.x, y: el.y });
  }
  atPointerDown = held ? shapePositions() : new Map();
}
/** The user is dragging or typing on the board: Robin's redraw waits until they finish. */
const userBusy = () => pointerDown || Boolean(api?.getAppState().editingTextElement);

/**
 * The scene with `robins` for Robin's elements. What the user added stays in front of them, unless they sent it behind.
 * It keeps its index and version, or another tab would take it for a newer one: only Robin's elements get new indexes.
 */
function withOthers(robins) {
  const all = api.getSceneElementsIncludingDeleted();
  const first = Math.max(0, all.findIndex(isRobin));
  const others = (list) => list.filter((e) => !isRobin(e)).map((e) => {
    if (e.isDeleted || !inRobins(e)) return e;
    // Robin's frames hold no text: it stands on its own.
    if (inFrame(e)) return { ...e, containerId: null, version: e.version + 1 };
    // Robin draws this label now.
    return labelled.has(e.id) ? { ...e, isDeleted: true, version: e.version + 1 } : e;
  });
  return [...others(all.slice(0, first)), ...robins.map((e) => ({ ...e, index: undefined })), ...others(all.slice(first))];
}

const sceneVersion = () => api.getSceneElementsIncludingDeleted().reduce((sum, e) => sum + e.version, 0);

/** Puts Robin's elements on the board. `shown` is always what is there: any difference is the user's. */
function write(robins, appState) {
  api.updateScene({ elements: withOthers(robins), appState, captureUpdate: CaptureUpdateAction.NEVER });
  labelled.clear();
  // What the user deleted is remembered: they may undo that.
  shown = new Map([...[...shown].filter(([, e]) => e.isDeleted), ...robins.map((e) => [e.id, e])]);
  written = sceneVersion();
  // The pointer is down: what Robin moved here is not the user's move.
  if (atPointerDown.size) atPointerDown = shapePositions();
}

/** The user changed something since `edits` were sent, or is about to: Robin must not draw over it. */
function userActed(edits) {
  if (userBusy()) return true;
  if (sceneVersion() !== written) {
    findEdits(true);
    written = sceneVersion();
  }
  return editsSent !== edits;
}

async function draw() {
  if (busy || !latest || !api || !loaded) return;
  busy = true;
  try {
    while (latest) {
      if (userBusy()) {
        setTimeout(draw, 200);
        break;
      }
      // The user may have changed something since the last check: keep it before redrawing over it.
      findEdits(true);
      const job = latest;
      const edits = editsSent;
      const graph = withLocalEdits(job.graph);
      latest = null;
      for (const { from, to } of graph.edges) for (const id of [ids.edge(from, to), ids.edgeText(from, to)]) edgeOf.set(id, { from, to });
      const lay = await layoutToFit(graph, paneWidth(), window.innerHeight - 70);
      const target = restoreElements(buildElements(graph, lay, shown), null, { refreshDimensions: false, repairBindings: false });
      const from = new Map(shown);
      const view = fitView(target);
      const t0 = performance.now();
      let first = true;
      for (;;) {
        if (userActed(edits)) {
          // Once more, with what they did.
          latest ??= job;
          break;
        }
        if (first) [goal, drawnRev] = [target, job.rev];
        const f = document.hidden ? 1 : Math.min(1, (performance.now() - t0) / TWEEN_MS);
        write(tween(from, target, 1 - (1 - f) ** 3), first ? view : undefined);
        if (f >= 1) goal = null;
        await frame();
        if (first) {
          // Painted: the new shapes are on screen (existing ones start moving to their new places).
          await frame();
          if (!job.drawn) send({ type: 'drawn', rev: job.rev, t: Date.now() });
          job.drawn = true;
          first = false;
        }
        if (f >= 1 || latest) break;
      }
      scheduleSave();
    }
  } catch (e) {
    console.error('robin board: draw failed', e);
  } finally {
    busy = false;
    answerSave();
  }
}

/** The code panel opened or closed and the board changed width: fit the drawing to what is left. */
async function refit() {
  await frame();
  await frame();
  if (api && shown.size) api.updateScene({ appState: fitView([...shown.values()], true), captureUpdate: CaptureUpdateAction.NEVER });
}

const READABLE_ZOOM = 0.7; // a shape's label is still readable
const TOOLBAR_BOTTOM = 64; // px: a shape above this is behind Excalidraw's toolbar
let pointed = null; // the node of the newest point

/** The user asked for this node: when it is off screen or too small to read, the view goes to it. */
function bringIntoView(node) {
  if (node !== pointed) return;
  // Moving the board under a drag would move what is dragged.
  if (userBusy()) {
    setTimeout(bringIntoView, 200, node);
    return;
  }
  const b = calloutBox(node);
  if (!b) return;
  const zoom = api.getAppState().zoom.value;
  if (zoom >= READABLE_ZOOM && b.x >= 0 && b.y >= TOOLBAR_BOTTOM && b.x + b.w <= paneWidth() && b.y + b.h <= window.innerHeight) return;
  const el = api.getSceneElements().find((e) => e.id === ids.node(node));
  const z = Math.max(zoom, READABLE_ZOOM);
  api.updateScene({
    appState: { zoom: { value: z }, scrollX: paneWidth() / (2 * z) - (el.x + el.width / 2), scrollY: window.innerHeight / (2 * z) - (el.y + el.height / 2) },
    captureUpdate: CaptureUpdateAction.NEVER,
  });
}

const openInEditor = (path, line) => send({ type: 'open_in_editor', path, line });

function connect() {
  const url = `ws://${location.host}${base.pathname}ws`;
  ws = new WebSocket(url);
  ws.onopen = () => {
    setStatus('Connected');
    resendEdits();
    lastSaved = '';
    loaded = heard = false;
  };
  ws.onmessage = (ev) => {
    let m;
    try { m = JSON.parse(ev.data); } catch { return; }
    if (m.type === 'graph') {
      confirmEdits(m.graph);
      latest = { rev: m.rev, graph: m.graph };
      draw();
    } else if (m.type === 'scene') {
      heard = true;
      scenes.push(m);
      takeScenes();
    } else if (m.type === 'save') {
      wanted = true;
      answerSave();
    } else if (m.type === 'status') {
      setStatus(m.text);
    } else if (m.type === 'callout') {
      showCallout(normalizeCallout(m));
    } else if (m.type === 'point') {
      const p = normalizePoint(m);
      pointed = p?.node ?? null;
      if (p?.show) bringIntoView(pointed);
      showPoint(p);
    } else if (m.type === 'code') {
      const c = m.path === null ? null : normalizeCode(m);
      if (c || m.path === null) showCode(c);
    }
  };
  ws.onclose = (ev) => {
    if (ev.code === 4001) { setStatus('Board closed'); return; }
    setStatus('Disconnected');
    setTimeout(connect, 1500);
  };
}

function Status() {
  const [s, set] = useState(statusText);
  useEffect(() => {
    setStatusView = set;
    set(statusText);
  }, []);
  return <div className="robin-status" title="Robin">Robin · {s}</div>;
}

const clearPoint = () => showPoint(null);

function App() {
  const [callout, setCallout] = useState(null);
  const [point, setPoint] = useState(null);
  const [code, setCode] = useState(null);
  const codeOpen = code !== null;
  const wasOpen = useRef(false);
  useEffect(() => {
    if (codeOpen !== wasOpen.current) { wasOpen.current = codeOpen; refit(); }
  }, [codeOpen]);
  useEffect(() => {
    showCallout = setCallout;
    showPoint = setPoint;
    showCode = setCode;
    const touched = () => { userViewAt = Date.now(); };
    // Scrolling the code is not moving the board.
    window.addEventListener('wheel', (e) => { if (!e.target.closest?.('#robin-code')) touched(); }, { passive: true });
    window.addEventListener('pointerdown', (e) => {
      pointerDown = true;
      if (api) atPointerDown = shapePositions();
      if (e.button === 1 || e.buttons === 4 || e.target.closest?.('.excalidraw')) touched();
    }, true);
    const released = () => {
      pointerDown = false;
      // After Excalidraw has handled the drop.
      setTimeout(findMoves, 0);
    };
    // The window lost focus: the press may have ended elsewhere, or the drag goes on.
    window.addEventListener('blur', () => {
      if (!pointerDown) return;
      pointerDown = false;
      setTimeout(() => { if (!pointerDown && atPointerDown.size) findMoves(true); }, 0);
    });
    window.addEventListener('pointermove', (e) => { if (e.buttons && atPointerDown.size) pointerDown = true; }, true);
    window.addEventListener('pointerup', released, true);
    // A press that a system gesture ends sends no pointerup.
    window.addEventListener('pointercancel', released, true);
    window.addEventListener('pagehide', () => sendNow(true));
    document.addEventListener('visibilitychange', () => { if (document.hidden) sendNow(); });
    connect();
  }, []);
  return (
    <div id="robin-split" className={codeOpen ? 'with-code' : undefined}>
      <div id="robin-board">
        <Excalidraw
          excalidrawAPI={(a) => { api = a; takeScenes(); draw(); }}
          initialData={{ appState: { viewBackgroundColor: '#ffffff', currentItemFontFamily: 6, name: 'Robin board' } }}
          onChange={() => {
            scheduleSave();
            clearTimeout(editTimer);
            editTimer = setTimeout(findEdits, EDIT_DEBOUNCE_MS);
          }}
          renderTopRightUI={() => <Status />}
        />
        <Ring point={point} boxOf={calloutBox} onDone={clearPoint} />
        <Callout callout={callout} boxOf={calloutBox} />
      </div>
      {code && <div id="robin-code"><CodePanel code={code} onOpen={openInEditor} /></div>}
    </div>
  );
}

// Draws a graph without robind (board/test/preview.mjs).
window.__robinShow = (graph) => { latest = { rev: -1, graph }; draw(); };

// Where a shape is on screen (window coordinates): the callout is placed from it, and the P0 test's mouse edits use it
// (board/test/p0-run.mjs --edit-at).
const screenBox = (id) => {
  const el = api?.getSceneElements().find((e) => e.id === id);
  if (!el) return null;
  const { zoom, scrollX, scrollY, offsetLeft, offsetTop } = api.getAppState();
  const z = zoom.value;
  return { x: (el.x + scrollX) * z + offsetLeft, y: (el.y + scrollY) * z + offsetTop, w: el.width * z, h: el.height * z };
};
window.__robinScreenBox = screenBox;
const calloutBox = (node) => screenBox(ids.node(node));

// Layout check used by the P0 test (board/test/p0-run.mjs): arrows crossing boxes and overlapping labels.
window.__robinCheck = () => {
  const els = api?.getSceneElements().filter(isRobin) ?? [];
  const shapes = els.filter((e) => e.id.startsWith('rb-n-'));
  const arrows = els.filter((e) => e.type === 'arrow');
  const texts = els.filter((e) => e.type === 'text');
  const inset = (r, d) => ({ x1: r.x + d, y1: r.y + d, x2: r.x + r.width - d, y2: r.y + r.height - d });
  const segHitsRect = (a, b, r) => {
    // Orthogonal segments: overlap of the segment's box with the rectangle.
    const x1 = Math.min(a[0], b[0]), x2 = Math.max(a[0], b[0]), y1 = Math.min(a[1], b[1]), y2 = Math.max(a[1], b[1]);
    return x2 > r.x1 && x1 < r.x2 && y2 > r.y1 && y1 < r.y2;
  };
  const crossings = [];
  for (const ar of arrows) {
    const pts = ar.points.map(([x, y]) => [ar.x + x, ar.y + y]);
    for (const s of shapes) {
      if (s.id === ar.startBinding?.elementId || s.id === ar.endBinding?.elementId) continue;
      const r = inset(s, 2);
      for (let i = 0; i + 1 < pts.length; i++) if (segHitsRect(pts[i], pts[i + 1], r)) { crossings.push([ar.id, s.id]); break; }
    }
  }
  const overlaps = [];
  const boxes = [...shapes, ...texts.filter((t) => !t.containerId?.startsWith('rb-n-'))];
  for (let i = 0; i < boxes.length; i++) for (let j = i + 1; j < boxes.length; j++) {
    const a = inset(boxes[i], 1), b = inset(boxes[j], 1);
    if (a.x2 > b.x1 && a.x1 < b.x2 && a.y2 > b.y1 && a.y1 < b.y2) {
      if (boxes[j].containerId === boxes[i].id || boxes[i].containerId === boxes[j].id) continue;
      overlaps.push([boxes[i].id, boxes[j].id]);
    }
  }
  const labels = shapes.map((s) => [s.id.slice(5), texts.find((t) => t.containerId === s.id)?.text.replace(/\n/g, ' ')]);
  return { shapes: shapes.length, arrows: arrows.length, crossings, overlaps, labels };
};

const css = document.createElement('style');
css.textContent = `.robin-status{font:500 13px system-ui,sans-serif;color:#495057;background:#f1f3f5;border-radius:8px;padding:8px 12px;white-space:nowrap}${panelCss}`;
document.head.appendChild(css);
createRoot(document.getElementById('root')).render(<App />);
