// Two things Robin adds to the board when it explains code: a callout on the node it is talking about, and a code
// panel docked on the right with its notes above the lines. Colours are the board's own (scene.js STYLE): yellow
// is Robin's note, blue is what Robin points at.
import { Fragment, useEffect, useMemo, useRef } from 'react';
import { highlight } from './code.js';

const GAP = 10; // callout tail length
const MARGIN = 8;
const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));

/**
 * A bubble just above a node (below it when there is no room), pointing at it. It is placed every frame from the
 * node's current place on screen, so it follows when the view pans or zooms or the node moves; it hides when the node
 * is off screen or gone. `boxOf(node)` gives the node's box in window coordinates, or null.
 */
export function Callout({ callout, boxOf }) {
  const layer = useRef(null);
  const bubble = useRef(null);
  useEffect(() => {
    if (!callout) return undefined;
    let raf = 0;
    let last = '';
    const place = () => {
      raf = requestAnimationFrame(place);
      const el = bubble.current;
      const L = layer.current?.getBoundingClientRect();
      if (!el || !L) return;
      const b = boxOf(callout.node);
      let key = 'hidden';
      if (b && b.x + b.w > L.left && b.x < L.right && b.y + b.h > L.top && b.y < L.bottom) {
        const w = el.offsetWidth, h = el.offsetHeight;
        const cx = b.x + b.w / 2 - L.left, top = b.y - L.top;
        const x = clamp(cx - w / 2, MARGIN, Math.max(MARGIN, L.width - w - MARGIN));
        const above = top - h - GAP >= MARGIN;
        const y = above ? top - h - GAP : top + b.h + GAP;
        const tail = clamp(cx - x, 14, Math.max(14, w - 14));
        key = `${Math.round(x)}|${Math.round(y)}|${above}|${Math.round(tail)}`;
        if (key !== last) {
          el.style.transform = `translate(${x}px, ${y}px)`;
          el.style.setProperty('--tail', `${tail}px`);
          el.dataset.side = above ? 'above' : 'below';
        }
      }
      if (key !== last) {
        el.style.opacity = key === 'hidden' ? '0' : '1';
        last = key;
      }
    };
    place();
    return () => cancelAnimationFrame(raf);
  }, [callout, boxOf]);
  return (
    <div className="robin-callout-layer" ref={layer}>
      {callout && <div className="robin-callout" ref={bubble} key={callout.node + callout.text}>{callout.text}</div>}
    </div>
  );
}

const RING_GAP = 6;
export const RING_MS = 4000; // the ring stays this long after the last time its node was named

/** A blue ring around the node being talked about. Placed every frame, like the callout, and gone after RING_MS. */
export function Ring({ point, boxOf, onDone }) {
  const layer = useRef(null);
  const ring = useRef(null);
  useEffect(() => {
    if (!point) return undefined;
    let raf = 0;
    const place = () => {
      raf = requestAnimationFrame(place);
      const el = ring.current;
      const L = layer.current?.getBoundingClientRect();
      if (!el || !L) return;
      const b = boxOf(point.node);
      el.style.opacity = b ? '1' : '0';
      if (!b) return;
      el.style.transform = `translate(${b.x - L.left - RING_GAP}px, ${b.y - L.top - RING_GAP}px)`;
      el.style.width = `${b.w + 2 * RING_GAP}px`;
      el.style.height = `${b.h + 2 * RING_GAP}px`;
    };
    place();
    const timer = setTimeout(onDone, RING_MS);
    return () => { cancelAnimationFrame(raf); clearTimeout(timer); };
  }, [point, boxOf, onDone]);
  return <div className="robin-callout-layer" ref={layer}>{point && <div className="robin-ring" ref={ring} />}</div>;
}

/**
 * The code, one row per line with its number, the focus lines marked and each note in its own row right above its
 * line: the notes take room in the column, so they never sit on any code. The focus scrolls into view smoothly.
 */
export function CodePanel({ code, onOpen }) {
  const body = useRef(null);
  const shownPath = useRef(null);
  const tokens = useMemo(() => highlight(code.lines, code.lang, code.path), [code]);
  const notes = useMemo(() => {
    const by = new Map();
    for (const n of code.notes) by.set(n.line, [...(by.get(n.line) ?? []), n.text]);
    return by;
  }, [code]);
  const [a, b] = code.focus ?? [0, -1];
  const digits = String(code.start + code.lines.length - 1).length;

  useEffect(() => {
    const el = body.current;
    if (!el) return;
    // A new file starts from its top, then moves to the focus. The same file moves from where it is.
    if (shownPath.current !== code.path) el.scrollTop = 0;
    shownPath.current = code.path;
    if (!code.focus) return;
    const first = el.querySelector(`[data-group="${a}"]`), last = el.querySelector(`[data-group="${b}"]`);
    if (!first || !last) return;
    const at = el.getBoundingClientRect().top - el.scrollTop;
    const top = first.getBoundingClientRect().top - at, bottom = last.getBoundingClientRect().bottom - at;
    // The focus in the middle of the panel when it fits. Otherwise its top, with a little of the code above it.
    const to = bottom - top <= el.clientHeight - 48 ? top - (el.clientHeight - (bottom - top)) / 2 : top - 24;
    el.scrollTo({ top: Math.max(0, to), left: 0, behavior: 'smooth' });
  }, [code, a, b]);

  return (
    <div className="robin-code">
      <div className="robin-code-head">
        <span className="robin-code-path" title={code.path}>{code.path}</span>
        <button type="button" className="robin-code-open" onClick={() => onOpen(code.path, code.focus ? a : code.start)}>Open in editor</button>
      </div>
      <div className="robin-code-body" ref={body} style={{ '--gw': `${digits}ch` }}>
        <div className="robin-code-lines">
          {code.lines.map((_, i) => {
            const n = code.start + i;
            return (
              <div className="robin-code-group" data-group={n} key={n}>
                {(notes.get(n) ?? []).map((t, k) => <div className="robin-note-row" key={k}><span className="robin-note">{t}</span></div>)}
                <div className={n >= a && n <= b ? 'robin-line focus' : 'robin-line'}>
                  <span className="robin-ln">{n}</span>
                  <span className="robin-src">
                    {tokens[i].map(([cls, s], k) => (cls ? <span className={`tk-${cls}`} key={k}>{s}</span> : <Fragment key={k}>{s}</Fragment>))}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

// The last rule is for the status pill: Excalidraw's top bar has no room for it beside the toolbar in the narrower board, so
// it moves under the toolbar, where it fits.
const MONO = 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';

export const panelCss = `
#robin-split{display:flex;height:100%}
#robin-board{position:relative;flex:1 1 0;min-width:0;height:100%}
#robin-code{flex:0 0 45%;min-width:0;height:100%;border-left:1px solid #dee2e6}
.robin-code{display:flex;flex-direction:column;height:100%;background:#fff}
.robin-code-head{display:flex;align-items:center;gap:12px;padding:10px 16px;background:#f8f9fa;border-bottom:1px solid #dee2e6}
.robin-code-path{flex:1;min-width:0;font:500 13px system-ui,sans-serif;color:#495057;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.robin-code-open{font:500 13px system-ui,sans-serif;color:#495057;background:#f1f3f5;border:0;border-radius:8px;padding:8px 12px;white-space:nowrap;cursor:pointer}
.robin-code-open:hover{background:#e9ecef}
.robin-code-body{flex:1;min-height:0;overflow:auto;padding:8px 0 24px}
.robin-code-lines{display:inline-block;min-width:100%;font:12.5px/20px ${MONO};color:#1e1e1e;tab-size:4}
.robin-line{display:flex;min-height:20px;white-space:pre}
.robin-line.focus{background:#e7f5ff;box-shadow:inset 3px 0 0 #1971c2}
.robin-ln{flex:none;box-sizing:content-box;width:var(--gw);padding:0 12px 0 16px;text-align:right;color:#adb5bd;user-select:none}
.robin-line.focus .robin-ln{color:#1971c2}
.robin-src{padding-right:24px}
.robin-note-row{padding:6px 24px 8px calc(var(--gw) + 28px)}
.robin-note{position:relative;display:inline-block;max-width:100%;font:500 13px/1.3 system-ui,sans-serif;color:#343a40;background:#fff9db;border:1px solid #e0b400;border-radius:8px;padding:4px 10px;white-space:normal}
.robin-note::after{content:'';position:absolute;left:14px;bottom:-6px;width:9px;height:9px;background:#fff9db;border:solid #e0b400;border-width:0 1px 1px 0;transform:rotate(45deg)}
.tk-kw{color:#6741d9}.tk-str{color:#2f9e44}.tk-com{color:#868e96;font-style:italic}.tk-num{color:#e8590c}.tk-ty{color:#1971c2}
#robin-split.with-code .layer-ui__wrapper__top-right{position:absolute;top:72px;right:12px}
.robin-callout-layer{position:absolute;inset:0;overflow:hidden;pointer-events:none;z-index:6}
.robin-ring{position:absolute;left:0;top:0;box-sizing:border-box;opacity:0;transition:opacity .15s;border:3px solid #1971c2;border-radius:12px;box-shadow:0 0 0 4px rgba(25,113,194,.2)}
.robin-callout{position:absolute;left:0;top:0;width:max-content;max-width:280px;opacity:0;transition:opacity .15s;font:500 13px/1.35 system-ui,sans-serif;color:#343a40;background:#fff9db;border:1px solid #e0b400;border-radius:8px;padding:8px 12px}
.robin-callout::after{content:'';position:absolute;left:calc(var(--tail,20px) - 5px);width:9px;height:9px;background:#fff9db;border:solid #e0b400;border-width:0 1px 1px 0}
.robin-callout[data-side=above]::after{bottom:-6px;transform:rotate(45deg)}
.robin-callout[data-side=below]::after{top:-6px;transform:rotate(225deg)}
`;
