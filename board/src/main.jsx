// Robin's board: robind pushes the diagram as a graph over a WebSocket; this page lays it out with ELK and draws it
// with Excalidraw. Each rendered revision is acknowledged with a timestamp so robind can measure speech end -> drawn.
import { useEffect, useRef, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { Excalidraw, CaptureUpdateAction, restoreElements, serializeAsJSON } from '@excalidraw/excalidraw';
import '@excalidraw/excalidraw/index.css';
import { layoutToFit } from './layout.js';
import { buildElements, bounds, ids, isRobin, tween } from './scene.js';
import { normalizeCallout, normalizeCode } from './code.js';
import { Callout, CodePanel, panelCss } from './panel.jsx';

const TWEEN_MS = 280;
const SAVE_DEBOUNCE_MS = 800;
const USER_VIEW_HOLD_MS = 15000;
const EDIT_DEBOUNCE_MS = 300;

const base = new URL('.', location.href);
let api = null;
let ws = null;
// Excalidraw may remount the status pill: the text lives here so a remount shows the current one.
let statusText = 'Connecting';
let setStatusView = () => {};
const setStatus = (t) => { statusText = t; setStatusView(t); };
// The callout and the code panel a lesson shows (App sets these).
let showCallout = () => {};
let showCode = () => {};

let latest = null; // {rev, graph} not yet drawn
let busy = false;
let settled = true; // the scene shows `shown` exactly (the last animation finished)
let shown = new Map(); // id -> Robin element as last drawn (target state)
let userViewAt = 0;
let saveTimer = null;
let editTimer = null;
// Edits sent to robind and not yet in the graph it sends back: applied here meanwhile, so a redraw that was
// already on its way does not undo them. node id -> {pin?, label?, deleted?}
const localEdits = new Map();
let lastSaved = '';

const send = (m) => { if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(m)); };
const frame = () => new Promise((r) => requestAnimationFrame(() => r()));
/** The drawing's width: the window's, less the code panel while it is open. */
const paneWidth = () => document.getElementById('robin-board')?.clientWidth || window.innerWidth;

function scheduleSave() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    if (!api) return;
    const data = serializeAsJSON(api.getSceneElementsIncludingDeleted(), api.getAppState(), api.getFiles(), 'local');
    if (data === lastSaved) return;
    lastSaved = data;
    send({ type: 'scene', data });
  }, SAVE_DEBOUNCE_MS);
}

const plain = (t) => String(t ?? '').replace(/\s+/g, ' ').trim();

/**
 * Finds what the user changed on Robin's shapes since Robin drew them: a label edited, a shape deleted (moves are
 * found around each drag, by findMoves). robind keeps the change (moved shapes stay put, edited labels stay) and tells the model.
 */
function findEdits(force = false) {
  if ((busy && !force) || !settled || !api) return;
  const now = new Map(api.getSceneElementsIncludingDeleted().map((e) => [e.id, e]));
  for (const [id, was] of shown) {
    const el = now.get(id);
    if (id.startsWith('rb-n-')) {
      const node = id.slice(5);
      if (!el || el.isDeleted) {
        if (!was.isDeleted) edit(node, { deleted: true });
        shown.set(id, { ...was, isDeleted: true });
      }
    } else if (id.startsWith('rb-nt-') && el && !el.isDeleted) {
      const label = plain(el.originalText ?? el.text);
      if (label && label !== plain(was.originalText ?? was.text)) {
        edit(id.slice(6), { label });
        shown.set(id, el);
      }
    }
  }
}

function edit(node, e) {
  send({ type: 'edit', id: node, ...e });
  const l = { ...localEdits.get(node) };
  if (e.deleted) l.deleted = true;
  if (e.label) l.label = e.label;
  if (e.x !== undefined) l.pin = [e.x, e.y];
  localEdits.set(node, l);
}

/** The graph with the user's edits that robind has not confirmed yet. Confirmed ones are forgotten. */
function withLocalEdits(graph) {
  if (!localEdits.size) return graph;
  const byId = new Map(graph.nodes.map((n) => [n.id, n]));
  for (const [id, l] of localEdits) {
    const n = byId.get(id);
    const done = l.deleted ? !n : n && (!l.label || n.label === l.label) && (!l.pin || (n.pin?.[0] === l.pin[0] && n.pin?.[1] === l.pin[1]));
    if (done) localEdits.delete(id);
  }
  if (!localEdits.size) return graph;
  const gone = new Set([...localEdits].filter(([, l]) => l.deleted).map(([id]) => id));
  return {
    ...graph,
    nodes: graph.nodes.filter((n) => !gone.has(n.id)).map((n) => {
      const l = localEdits.get(n.id);
      return l ? { ...n, ...(l.label ? { label: l.label } : {}), ...(l.pin ? { pin: l.pin } : {}) } : n;
    }),
    edges: graph.edges.filter((e) => !gone.has(e.from) && !gone.has(e.to)),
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
function findMoves() {
  if (!api) return;
  const now = new Map(api.getSceneElements().filter((e) => e.id.startsWith('rb-n-')).map((e) => [e.id, e]));
  for (const [id, [x, y]] of atPointerDown) {
    const el = now.get(id);
    if (!el || (Math.abs(el.x - x) <= 1 && Math.abs(el.y - y) <= 1)) continue;
    edit(id.slice(5), { x: Math.round(el.x), y: Math.round(el.y) });
    if (shown.has(id)) shown.set(id, { ...shown.get(id), x: el.x, y: el.y });
  }
  atPointerDown = new Map();
}
/** The user is dragging or typing on the board: Robin's redraw waits until they finish. */
const userBusy = () => pointerDown || Boolean(api?.getAppState().editingTextElement);

async function draw() {
  if (busy || !latest || !api) return;
  if (userBusy()) {
    setTimeout(draw, 200);
    return;
  }
  busy = true;
  try {
    while (latest) {
      // The user may have changed something since the last check: keep it before redrawing over it.
      findEdits(true);
      const { rev } = latest;
      const graph = withLocalEdits(latest.graph);
      latest = null;
      const lay = await layoutToFit(graph, paneWidth(), window.innerHeight - 70);
      const target = restoreElements(buildElements(graph, lay, shown), null, { refreshDimensions: false, repairBindings: false });
      const from = new Map([...shown].map(([k, v]) => [k, v]));
      const view = fitView(target);
      const others = () => api.getSceneElementsIncludingDeleted().filter((e) => !isRobin(e));
      const t0 = performance.now();
      settled = false;
      let first = true;
      for (;;) {
        const f = Math.min(1, (performance.now() - t0) / TWEEN_MS);
        const ease = 1 - (1 - f) ** 3;
        api.updateScene({
          elements: [...others(), ...tween(from, target, ease)],
          appState: first ? view : undefined,
          captureUpdate: CaptureUpdateAction.NEVER,
        });
        await frame();
        if (first) {
          // Painted: the new shapes are on screen (existing ones start moving to their new places).
          await frame();
          send({ type: 'drawn', rev, t: Date.now() });
          first = false;
        }
        if (f >= 1 || latest) {
          settled = f >= 1;
          break;
        }
      }
      shown = new Map(target.map((e) => [e.id, e]));
      scheduleSave();
    }
  } catch (e) {
    console.error('robin board: draw failed', e);
  } finally {
    busy = false;
  }
}

/** The code panel opened or closed and the board changed width: fit the drawing to what is left. */
async function refit() {
  await frame();
  await frame();
  if (api && shown.size) api.updateScene({ appState: fitView([...shown.values()], true), captureUpdate: CaptureUpdateAction.NEVER });
}

const openInEditor = (path, line) => send({ type: 'open_in_editor', path, line });

function connect() {
  const url = `ws://${location.host}${base.pathname}ws`;
  ws = new WebSocket(url);
  ws.onopen = () => setStatus('Connected');
  ws.onmessage = (ev) => {
    let m;
    try { m = JSON.parse(ev.data); } catch { return; }
    if (m.type === 'graph') {
      latest = { rev: m.rev, graph: m.graph };
      draw();
    } else if (m.type === 'status') {
      setStatus(m.text);
    } else if (m.type === 'callout') {
      showCallout(normalizeCallout(m));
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

function App() {
  const [callout, setCallout] = useState(null);
  const [code, setCode] = useState(null);
  const codeOpen = code !== null;
  const wasOpen = useRef(false);
  useEffect(() => {
    if (codeOpen !== wasOpen.current) { wasOpen.current = codeOpen; refit(); }
  }, [codeOpen]);
  useEffect(() => {
    showCallout = setCallout;
    showCode = setCode;
    const touched = () => { userViewAt = Date.now(); };
    // Scrolling the code is not moving the board.
    window.addEventListener('wheel', (e) => { if (!e.target.closest?.('#robin-code')) touched(); }, { passive: true });
    window.addEventListener('pointerdown', (e) => {
      pointerDown = true;
      if (api) atPointerDown = shapePositions();
      if (e.button === 1 || e.buttons === 4 || e.target.closest?.('.excalidraw')) touched();
    }, true);
    window.addEventListener('pointerup', () => {
      pointerDown = false;
      // After Excalidraw has handled the drop.
      setTimeout(findMoves, 0);
    }, true);
    connect();
  }, []);
  return (
    <div id="robin-split" className={codeOpen ? 'with-code' : undefined}>
      <div id="robin-board">
        <Excalidraw
          excalidrawAPI={(a) => { api = a; draw(); }}
          initialData={{ appState: { viewBackgroundColor: '#ffffff', currentItemFontFamily: 6, name: 'Robin board' } }}
          onChange={() => {
            scheduleSave();
            clearTimeout(editTimer);
            editTimer = setTimeout(findEdits, EDIT_DEBOUNCE_MS);
          }}
          renderTopRightUI={() => <Status />}
        />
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
