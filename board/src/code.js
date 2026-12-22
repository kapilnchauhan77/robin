// What the code panel and the callout need before they draw: the messages cleaned up, and a small tokenizer for the
// code. No DOM here, so board/test/code-fixture.mjs runs it in node.

export const MAX_LINES = 2000;
export const NOTE_MAX = 80;
export const CALLOUT_MAX = 140;

const clip = (s, max) => {
  const t = String(s ?? '').replace(/\s+/g, ' ').trim();
  const cs = [...t];
  return cs.length > max ? `${cs.slice(0, max - 1).join('')}\u2026` : t;
};

/** `{"type":"callout","node","text"}` -> {node, text}, or null when there is nothing to show (null node or no text). */
export function normalizeCallout(m) {
  const text = clip(m.text, CALLOUT_MAX);
  return typeof m.node === 'string' && m.node && text ? { node: m.node, text } : null;
}

/** `{"type":"point","node","show"}` -> {node, show}, or null when it names no node. */
export function normalizePoint(m) {
  return typeof m.node === 'string' && m.node ? { node: m.node, show: m.show === true } : null;
}

/**
 * `{"type":"code",...}` -> what the panel draws, or null when the message is unusable. Focus and notes are line
 * numbers of the file (the numbers the panel shows); a note on a line that is not shown is dropped.
 */
export function normalizeCode(m) {
  if (typeof m.path !== 'string' || !m.path || !Array.isArray(m.lines)) return null;
  const lines = m.lines.slice(0, MAX_LINES).map((l) => String(l ?? '').replace(/\r$/, ''));
  const start = Number.isInteger(m.start) && m.start > 0 ? m.start : 1;
  const end = start + lines.length - 1;
  let focus = null;
  if (lines.length && Array.isArray(m.focus) && m.focus.length === 2 && m.focus.every(Number.isFinite)) {
    const at = (n) => Math.max(start, Math.min(end, Math.round(n)));
    focus = [at(Math.min(...m.focus)), at(Math.max(...m.focus))];
  }
  const notes = (Array.isArray(m.notes) ? m.notes : [])
    .filter((n) => n && Number.isInteger(n.line) && n.line >= start && n.line <= end)
    .map((n) => ({ line: n.line, text: clip(n.text, NOTE_MAX) }))
    .filter((n) => n.text);
  return { path: m.path, lang: typeof m.lang === 'string' ? m.lang : '', start, lines, focus, notes };
}

// ---- Syntax colours -------------------------------------------------------------------------------------------

const words = (s) => new Set(s.split(/\s+/).filter(Boolean));
const C_COMMENTS = { line: ['//'], block: ['/*', '*/'] };
const HASH = { line: ['#'], block: null };

const SPECS = {
  rust: {
    ...C_COMMENTS, quotes: '"\'', chars: true, multi: [],
    kw: words('as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while'),
  },
  swift: {
    ...C_COMMENTS, quotes: '"', multi: ['"""'],
    kw: words('actor as associatedtype async await break case catch class continue default defer do else enum extension fallthrough false fileprivate final for func guard if import in indirect init inout internal is let nil nonisolated open operator override private protocol public repeat rethrows return self Self static struct subscript super switch throw throws true try typealias var where while'),
  },
  js: {
    ...C_COMMENTS, quotes: '"\'', multi: ['`'],
    kw: words('async await break case catch class const continue debugger default delete do else enum export extends false finally for from function if implements import in instanceof interface let new null of private protected public readonly return static super switch this throw true try type typeof undefined var void while with yield'),
  },
  python: {
    ...HASH, quotes: '"\'', multi: ['"""', "'''"],
    kw: words('and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return self True try while with yield'),
  },
  go: {
    ...C_COMMENTS, quotes: '"\'', chars: true, multi: ['`'],
    kw: words('break case chan const continue default defer else fallthrough false for func go goto if import interface map nil package range return select struct switch true type var'),
  },
  java: {
    ...C_COMMENTS, quotes: '"\'', multi: ['"""'],
    kw: words('abstract assert boolean break byte case catch char class const continue default do double else enum extends false final finally float for if implements import in instanceof int interface long namespace new null override package private protected public return short static super switch synchronized this throw throws true try using val var void volatile when while'),
  },
  cpp: {
    ...C_COMMENTS, quotes: '"\'', multi: [],
    kw: words('auto break case catch char class const constexpr continue default delete do double else enum explicit extern false float for friend goto if inline int long namespace new nullptr operator private protected public register return short signed sizeof static struct switch template this throw true try typedef typename union unsigned using virtual void volatile while'),
  },
  ruby: {
    ...HASH, quotes: '"\'', multi: [],
    kw: words('alias and begin break case class def do else elsif end ensure false for if in module next nil not or redo rescue retry return self super then true undef unless until when while yield'),
  },
  shell: {
    ...HASH, quotes: '"\'', multi: [],
    kw: words('case do done elif else esac exit export fi for function if in local return select then until while'),
  },
  json: { line: [], block: null, quotes: '"', multi: [], kw: words('true false null') },
  yaml: { ...HASH, quotes: '"\'', multi: [], kw: words('true false null yes no') },
};

const ALIASES = {
  rs: 'rust', ts: 'js', tsx: 'js', jsx: 'js', javascript: 'js', typescript: 'js', mjs: 'js', cjs: 'js',
  py: 'python', kt: 'java', kotlin: 'java', cs: 'java', csharp: 'java', scala: 'java',
  c: 'cpp', 'c++': 'cpp', cc: 'cpp', cxx: 'cpp', h: 'cpp', hpp: 'cpp', m: 'cpp', objc: 'cpp',
  rb: 'ruby', sh: 'shell', bash: 'shell', zsh: 'shell', yml: 'yaml', toml: 'yaml',
};

/** The tokenizer's language for a `lang` the model gave, or for the file's extension when it gave none. */
export function langOf(lang, path) {
  const l = String(lang || String(path).split('.').pop() || '').toLowerCase();
  return SPECS[l] ? l : ALIASES[l] ?? null;
}

const NUM = /^(0[xX][0-9a-fA-F_]+|0[bB][01_]+|\d[\d_]*(\.\d[\d_]*)?([eE][+-]?\d+)?)[A-Za-z0-9]*/;
const IDENT = /^[A-Za-z_$][\w$]*/;
const CHAR = /^'(\\u\{[0-9a-fA-F]+\}|\\.|[^'\\])'/;

/** Index just after the closing `delim` at or after `from` (a backslash skips the next character), or -1. */
function closeAt(line, delim, from) {
  for (let k = from; k < line.length;) {
    if (line[k] === '\\') k += 2;
    else if (line.startsWith(delim, k)) return k + delim.length;
    else k++;
  }
  return -1;
}

/**
 * One list of [class, text] per line: class is 'kw', 'str', 'com', 'num', 'ty' or null (plain). Comments and strings
 * that run over several lines carry on in the next one. A language it does not know comes back plain.
 */
export function highlight(lines, lang, path = '') {
  const spec = SPECS[langOf(lang, path)];
  if (!spec) return lines.map((l) => [[null, l]]);
  let inBlock = false;
  let multi = null;
  return lines.map((line) => {
    const out = [];
    const push = (cls, s) => {
      if (!s) return;
      const last = out[out.length - 1];
      if (last && last[0] === cls) last[1] += s;
      else out.push([cls, s]);
    };
    let i = 0;
    while (i < line.length) {
      const ch = line[i];
      if (inBlock || multi) {
        const delim = inBlock ? spec.block[1] : multi;
        const k = inBlock ? line.indexOf(delim, i) : -1;
        const end = inBlock ? (k < 0 ? -1 : k + delim.length) : closeAt(line, delim, i);
        push(inBlock ? 'com' : 'str', line.slice(i, end < 0 ? line.length : end));
        if (end < 0) break;
        inBlock = false;
        multi = null;
        i = end;
        continue;
      }
      const prefix = spec.line.find((p) => line.startsWith(p, i) && (p !== '#' || i === 0 || /\s/.test(line[i - 1])));
      if (prefix) { push('com', line.slice(i)); break; }
      if (spec.block && line.startsWith(spec.block[0], i)) {
        inBlock = true;
        push('com', spec.block[0]);
        i += spec.block[0].length;
        continue;
      }
      const open = spec.multi.find((d) => line.startsWith(d, i));
      if (open) {
        multi = open;
        push('str', open);
        i += open.length;
        continue;
      }
      if (spec.quotes.includes(ch)) {
        if (ch === "'" && spec.chars) {
          const m = CHAR.exec(line.slice(i));
          if (m) { push('str', m[0]); i += m[0].length; } else { push(null, ch); i++; }
          continue;
        }
        const j = closeAt(line, ch, i + 1);
        // An unclosed " runs to the end of the line. An unclosed ' is an apostrophe.
        if (j < 0 && ch === "'") { push(null, ch); i++; continue; }
        const stop = j < 0 ? line.length : j;
        push('str', line.slice(i, stop));
        i = stop;
        continue;
      }
      if (ch >= '0' && ch <= '9' && !(i > 0 && /[\w$]/.test(line[i - 1]))) {
        const m = NUM.exec(line.slice(i));
        push('num', m[0]);
        i += m[0].length;
        continue;
      }
      if (/[A-Za-z_$]/.test(ch)) {
        const m = IDENT.exec(line.slice(i));
        const w = m[0];
        push(spec.kw.has(w) ? 'kw' : /^[A-Z][a-z0-9]/.test(w) ? 'ty' : null, w);
        i += w.length;
        continue;
      }
      push(null, ch);
      i++;
    }
    return out.length ? out : [[null, '']];
  });
}
