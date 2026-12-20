//! `robin-hook` (docs/AGENTS.md): what a Claude Code hook or a Codex `notify` call sends to robind, and the installer
//! that adds Robin's entries to `~/.claude/settings.json` and `~/.codex/config.toml`.
//!
//! The hook sends only the agent, the session id, the working folder and the event kind. Never the message text.
//! The installer edits the files as text: everything outside Robin's own entries stays byte for byte.
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Set in the environment of every agent run Robin starts, so its own runs never come back as events.
pub const JOB_ENV: &str = "ROBIN_AGENT_JOB";
/// The Claude Code hook events Robin listens to: a permission prompt or an idle prompt, and a finished turn.
pub const CLAUDE_EVENTS: [&str; 2] = ["Notification", "Stop"];

/// The socket robind takes agent events on (not the app's socket: a connection there would replace the app).
pub fn default_socket() -> PathBuf {
    if let Some(p) = std::env::var_os("ROBIN_AGENTS_SOCK") {
        return PathBuf::from(p);
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support/Robin/agents.sock")
}

fn id_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 100 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn event(agent: &str, session: &str, cwd: &str, kind: &str) -> Option<Value> {
    (id_ok(session) && cwd.starts_with('/') && cwd.len() <= 1024 && !cwd.contains('\0'))
        .then(|| json!({"type": "agent_event", "agent": agent, "session": session, "cwd": cwd, "kind": kind}))
}

/// A Claude Code hook's stdin (`session_id`, `cwd`, `hook_event_name`): `Notification` is input needed, `Stop` a
/// finished turn. Anything else, or a malformed payload, sends nothing. The message field is never read.
pub fn from_claude(stdin: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(stdin).ok()?;
    let kind = match v["hook_event_name"].as_str()? {
        "Notification" => "needs_input",
        "Stop" => "done",
        _ => return None,
    };
    event("claude", v["session_id"].as_str()?, v["cwd"].as_str()?, kind)
}

/// A Codex `notify` argument (`type`, `thread-id`, `cwd`): a finished turn is `done`, an approval or input request
/// is `needs_input`. The messages in it are never read.
pub fn from_codex(arg: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(arg).ok()?;
    let t = v["type"].as_str()?;
    let kind = if t.contains("approval") || t.contains("input") {
        "needs_input"
    } else if t == "agent-turn-complete" || t == "turn-ended" {
        "done"
    } else {
        return None;
    };
    let session = ["thread-id", "thread_id", "session-id", "session_id"].iter().find_map(|k| v[*k].as_str())?;
    event("codex", session, v["cwd"].as_str()?, kind)
}

/// Sends one frame (docs/PROTOCOL.md framing) and returns at once. A missing socket or a slow daemon is ignored:
/// a hook must never hold the agent up.
pub fn send(sock: &Path, msg: &Value) {
    use std::io::Write;
    use std::time::Duration;
    let Ok(body) = serde_json::to_vec(msg) else { return };
    let Ok(mut s) = std::os::unix::net::UnixStream::connect(sock) else { return };
    let _ = s.set_write_timeout(Some(Duration::from_millis(100)));
    let mut buf = (body.len() as u32).to_be_bytes().to_vec();
    buf.extend_from_slice(&body);
    let _ = s.write_all(&buf);
}

// MARK: installer

/// What the installer does to one file.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// The new text. The file is backed up and replaced.
    Change(String),
    /// Robin's entries are already there (install) or absent (uninstall).
    Same,
    /// Not safe to edit: the reason. The file is left alone.
    Skip(String),
}

/// Single-quoted for `sh`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The hook command in `settings.json`.
pub fn claude_command(hook: &Path) -> String {
    format!("{} claude", sh_quote(&hook.to_string_lossy()))
}

fn is_ours_cmd(cmd: &str) -> bool {
    cmd.contains("robin-hook") && cmd.trim_end().ends_with(" claude")
}

/// A hook group that holds only Robin's command.
fn is_ours_group(v: &Value) -> bool {
    v["hooks"].as_array().is_some_and(|h| !h.is_empty() && h.iter().all(|x| x["command"].as_str().is_some_and(is_ours_cmd)))
}

fn offset(text: &str, part: &str) -> usize {
    part.as_ptr() as usize - text.as_ptr() as usize
}

/// The members of the object `text[s..e]`: key, value start, value end, in file order.
fn members(text: &str, s: usize, e: usize) -> Result<Vec<(String, usize, usize)>, String> {
    let m: BTreeMap<String, &RawValue> = serde_json::from_str(&text[s..e]).map_err(|e| format!("not a JSON object ({e})"))?;
    let mut v: Vec<_> = m.into_iter().map(|(k, r)| (k, offset(text, r.get()), offset(text, r.get()) + r.get().len())).collect();
    v.sort_by_key(|x| x.1);
    Ok(v)
}

/// The elements of the array `text[s..e]`: start, end.
fn elements(text: &str, s: usize, e: usize) -> Result<Vec<(usize, usize)>, String> {
    let a: Vec<&RawValue> = serde_json::from_str(&text[s..e]).map_err(|e| format!("not a JSON array ({e})"))?;
    Ok(a.into_iter().map(|r| (offset(text, r.get()), offset(text, r.get()) + r.get().len())).collect())
}

/// The whitespace that starts the line holding `pos`.
fn line_indent(text: &str, pos: usize) -> String {
    let start = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    text[start..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
}

/// `v` pretty-printed (2 spaces), every line after the first indented by `ind`.
fn pretty(v: &Value, ind: &str) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default().replace('\n', &format!("\n{ind}"))
}

/// Adds `item` (already indented text) at the end of the object or array `text[s..e]`.
fn append(text: &str, s: usize, e: usize, last_end: Option<usize>, first_start: Option<usize>, item: impl Fn(&str) -> String) -> String {
    match (last_end, first_start) {
        (Some(le), Some(fs)) => {
            let ind = line_indent(text, fs);
            format!("{},\n{ind}{}{}", &text[..le], item(&ind), &text[le..])
        }
        _ => {
            let outer = line_indent(text, s);
            let ind = format!("{outer}  ");
            let open = &text[s..s + 1];
            let close = &text[e - 1..e];
            format!("{}{open}\n{ind}{}\n{outer}{close}{}", &text[..s], item(&ind), &text[e..])
        }
    }
}

/// Removes the element or member spanning `a..b` (for a member, `a` is its key's opening quote) with the comma that
/// joins it to a neighbour.
fn remove(text: &str, a: usize, b: usize, prev_end: Option<usize>, next_start: Option<usize>) -> String {
    match (prev_end, next_start) {
        (Some(pe), _) => format!("{}{}", &text[..pe], &text[b..]),
        (None, Some(ns)) => format!("{}{}", &text[..a], &text[ns..]),
        (None, None) => {
            // The only one: the brackets stay, empty.
            let open = text[..a].rfind(['[', '{']).map_or(a, |i| i + 1);
            let close = text[b..].find([']', '}']).map_or(b, |i| b + i);
            format!("{}{}", &text[..open], &text[close..])
        }
    }
}

/// The opening quote of the key whose value starts at `vs`.
fn key_start(text: &str, vs: usize) -> usize {
    let colon = text[..vs].rfind(':').unwrap_or(vs);
    let close = text[..colon].rfind('"').unwrap_or(colon);
    let mut i = close;
    while i > 0 {
        i -= 1;
        if text.as_bytes()[i] == b'"' && (i == 0 || text.as_bytes()[i - 1] != b'\\') {
            return i;
        }
    }
    0
}

/// Removes member `idx` of `ms` (the members of an object) from `text`.
fn remove_member(text: &str, ms: &[(String, usize, usize)], idx: usize) -> String {
    let (_, vs, ve) = ms[idx];
    let prev = idx.checked_sub(1).map(|p| ms[p].2);
    let next = ms.get(idx + 1).map(|m| key_start(text, m.1));
    remove(text, key_start(text, vs), ve, prev, next)
}

/// `settings.json` without Robin's hook groups. Removes an event list, and then `hooks`, that only Robin filled.
pub fn claude_uninstall(text: &str) -> Result<Edit, String> {
    let mut t = text.to_string();
    if t.trim().is_empty() {
        return Ok(Edit::Same);
    }
    loop {
        let top = members(&t, 0, t.len())?;
        let Some(hi) = top.iter().position(|m| m.0 == "hooks") else { break };
        let (_, hs, he) = top[hi];
        let ev = members(&t, hs, he)?;
        let mut changed = false;
        for (ei, (name, s, e)) in ev.iter().enumerate() {
            if !CLAUDE_EVENTS.contains(&name.as_str()) {
                continue;
            }
            let els = elements(&t, *s, *e)?;
            let Some(i) = els.iter().position(|(a, b)| serde_json::from_str::<Value>(&t[*a..*b]).is_ok_and(|v| is_ours_group(&v))) else { continue };
            t = if els.len() == 1 {
                if ev.len() == 1 {
                    remove_member(&t, &top, hi)
                } else {
                    remove_member(&t, &ev, ei)
                }
            } else {
                remove(&t, els[i].0, els[i].1, i.checked_sub(1).map(|p| els[p].1), els.get(i + 1).map(|n| n.0))
            };
            changed = true;
            break;
        }
        if !changed {
            break;
        }
    }
    Ok(if t == text { Edit::Same } else { Edit::Change(t) })
}

/// `settings.json` with Robin's hook group added to `Notification` and `Stop` (async, 5 s), after the user's own.
pub fn claude_install(text: &str, hook: &Path) -> Result<Edit, String> {
    let base = match claude_uninstall(text)? {
        Edit::Change(t) => t,
        _ => text.to_string(),
    };
    let group = json!({"hooks": [{"type": "command", "command": claude_command(hook), "async": true, "timeout": 5}]});
    let mut t = if base.trim().is_empty() { "{}\n".to_string() } else { base };
    for name in CLAUDE_EVENTS {
        let top = members(&t, 0, t.len())?;
        let (os, oe) = object_span(&t)?;
        t = match top.iter().find(|m| m.0 == "hooks") {
            None => {
                let hooks = json!({ name: [group.clone()] });
                append(&t, os, oe, top.last().map(|m| m.2), top.first().map(|m| key_start(&t, m.1)), |ind| format!("\"hooks\": {}", pretty(&hooks, ind)))
            }
            Some((_, hs, he)) => {
                if !t[*hs..].starts_with('{') {
                    return Err("\"hooks\" is not an object".into());
                }
                let ev = members(&t, *hs, *he)?;
                match ev.iter().find(|m| m.0 == name) {
                    None => append(&t, *hs, *he, ev.last().map(|m| m.2), ev.first().map(|m| key_start(&t, m.1)), |ind| {
                        format!("\"{name}\": {}", pretty(&json!([group.clone()]), ind))
                    }),
                    Some((_, s, e)) => {
                        if !t[*s..].starts_with('[') {
                            return Err(format!("\"hooks.{name}\" is not a list"));
                        }
                        let els = elements(&t, *s, *e)?;
                        append(&t, *s, *e, els.last().map(|x| x.1), els.first().map(|x| x.0), |ind| pretty(&group, ind))
                    }
                }
            }
        };
    }
    Ok(if t == text { Edit::Same } else { Edit::Change(t) })
}

/// The span of the top-level object (without surrounding whitespace).
fn object_span(text: &str) -> Result<(usize, usize), String> {
    let s = text.find('{').ok_or("not a JSON object")?;
    let e = text.rfind('}').ok_or("not a JSON object")? + 1;
    Ok((s, e))
}

// MARK: Codex config.toml

/// A top-level `notify = [...]`: the statement's line span, the array's `[` position, and each string with its span.
#[derive(Debug, PartialEq)]
struct Notify {
    line: (usize, usize),
    open: usize,
    items: Vec<(String, usize, usize)>,
}

/// Finds the top-level `notify` (before the first table). Only a plain array of one-line strings is understood;
/// anything else is an error, so the installer leaves the file alone.
fn find_notify(text: &str) -> Result<Option<Notify>, String> {
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let start = pos;
        pos += line.len();
        let tl = line.trim_start();
        if tl.starts_with('[') {
            return Ok(None);
        }
        let Some(rest) = tl.strip_prefix("notify") else { continue };
        let r = rest.trim_start();
        if !r.starts_with('=') {
            continue;
        }
        let eq = start + (line.len() - tl.len()) + ("notify".len() + rest.len() - r.len());
        return parse_array(text, eq + 1, start).map(Some);
    }
    Ok(None)
}

fn parse_array(text: &str, from: usize, line_start: usize) -> Result<Notify, String> {
    let b = text.as_bytes();
    let mut i = from;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() && (b[*i] == b' ' || b[*i] == b'\t' || b[*i] == b'\n' || b[*i] == b'\r') {
            *i += 1;
        }
    };
    skip_ws(&mut i);
    if b.get(i) != Some(&b'[') {
        return Err("notify is not a list".into());
    }
    let open = i;
    i += 1;
    let mut items = vec![];
    loop {
        skip_ws(&mut i);
        match b.get(i) {
            Some(b']') => {
                i += 1;
                break;
            }
            Some(b'"') | Some(b'\'') => {
                let (s, end) = parse_string(text, i)?;
                items.push((s, i, end));
                i = end;
                skip_ws(&mut i);
                match b.get(i) {
                    Some(b',') => i += 1,
                    Some(b']') => {}
                    _ => return Err("notify has something other than strings".into()),
                }
            }
            _ => return Err("notify has something other than strings".into()),
        }
    }
    // The rest of the line may hold a comment only.
    let eol = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
    let tail = text[i..eol].trim();
    if !(tail.is_empty() || tail.starts_with('#')) {
        return Err("notify is followed by something on its line".into());
    }
    Ok(Notify { line: (line_start, eol), open, items })
}

/// One TOML basic or literal string starting at `at`: its value and the position after it.
fn parse_string(text: &str, at: usize) -> Result<(String, usize), String> {
    let q = text.as_bytes()[at] as char;
    if text[at..].starts_with("\"\"\"") || text[at..].starts_with("'''") {
        return Err("notify uses a multi-line string".into());
    }
    let mut out = String::new();
    let mut it = text[at + 1..].char_indices();
    while let Some((n, c)) = it.next() {
        match c {
            '\n' => break,
            c if c == q => return Ok((out, at + 1 + n + 1)),
            '\\' if q == '"' => {
                let (_, e) = it.next().ok_or("bad escape")?;
                match e {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    'u' | 'U' => {
                        let len = if e == 'u' { 4 } else { 8 };
                        let hex: String = (0..len).filter_map(|_| it.next().map(|x| x.1)).collect();
                        let ch = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).ok_or("bad escape")?;
                        out.push(ch);
                    }
                    _ => return Err("bad escape".into()),
                }
            }
            c => out.push(c),
        }
    }
    Err("unterminated string in notify".into())
}

/// A TOML basic string.
fn toml_str(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => o.push_str(&format!("\\u{:04X}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn is_ours_notify(n: &Notify) -> bool {
    n.items.first().is_some_and(|i| i.0.ends_with("/robin-hook")) && n.items.get(1).is_some_and(|i| i.0 == "codex")
}

/// `config.toml` without Robin's `notify`: the user's own command comes back exactly as it was.
pub fn codex_uninstall(text: &str) -> Result<Edit, String> {
    let Some(n) = find_notify(text)? else { return Ok(Edit::Same) };
    if !is_ours_notify(&n) {
        return Ok(Edit::Same);
    }
    let t = match n.items.get(2) {
        // Exactly what install put after `[`: Robin's two strings, `"--then"` and one ", ".
        Some(then) if then.0 == "--then" && n.items.len() > 3 => {
            let end = if text[then.2..].starts_with(", ") { then.2 + 2 } else { then.2 };
            format!("{}{}", &text[..n.open + 1], &text[end..])
        }
        _ => format!("{}{}", &text[..n.line.0], &text[n.line.1..]),
    };
    Ok(Edit::Change(t))
}

/// `config.toml` with Robin's `notify`. A `notify` of the user's is kept and chained: Robin's hook runs it with the
/// same arguments (`--then`). A `notify` Robin cannot read safely is reported and left alone.
pub fn codex_install(text: &str, hook: &Path) -> Result<Edit, String> {
    let base = match codex_uninstall(text) {
        Ok(Edit::Change(t)) => t,
        Ok(_) => text.to_string(),
        Err(e) => return Ok(Edit::Skip(e)),
    };
    let ours = format!("{}, \"codex\"", toml_str(&hook.to_string_lossy()));
    let t = match find_notify(&base) {
        Err(e) => return Ok(Edit::Skip(e)),
        Ok(None) => format!("notify = [{ours}]\n{base}"),
        Ok(Some(n)) if n.items.is_empty() => return Ok(Edit::Skip("notify is an empty list".into())),
        Ok(Some(n)) => format!("{}{ours}, \"--then\", {}", &base[..n.open + 1], &base[n.open + 1..]),
    };
    Ok(if t == text { Edit::Same } else { Edit::Change(t) })
}

/// The program and arguments of a chained `notify`: what follows `--then` in Robin's own arguments.
pub fn chained(args: &[String]) -> Option<(&String, &[String])> {
    let i = args.iter().position(|a| a == "--then")?;
    let rest = &args[i + 1..];
    rest.split_first()
}

// MARK: diff

/// A unified diff of two texts (3 lines of context), for `install --dry-run`.
pub fn diff(label: &str, a: &str, b: &str) -> String {
    let x: Vec<&str> = a.split_inclusive('\n').collect();
    let y: Vec<&str> = b.split_inclusive('\n').collect();
    let (n, m) = (x.len(), y.len());
    // Longest common subsequence table, from the end.
    let mut l = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            l[i][j] = if x[i] == y[j] { l[i + 1][j + 1] + 1 } else { l[i + 1][j].max(l[i][j + 1]) };
        }
    }
    // (tag, old line no, new line no, text)
    let mut ops: Vec<(char, usize, usize, &str)> = vec![];
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && x[i] == y[j] {
            ops.push((' ', i, j, x[i]));
            i += 1;
            j += 1;
        } else if i < n && (j == m || l[i + 1][j] >= l[i][j + 1]) {
            ops.push(('-', i, j, x[i]));
            i += 1;
        } else {
            ops.push(('+', i, j, y[j]));
            j += 1;
        }
    }
    let mut out = format!("--- {label}\n+++ {label} (with Robin)\n");
    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, o)| o.0 != ' ').map(|(k, _)| k).collect();
    let mut k = 0;
    while k < changed.len() {
        let from = changed[k].saturating_sub(3);
        let mut to = changed[k];
        while k < changed.len() && changed[k] <= to + 7 {
            to = changed[k];
            k += 1;
        }
        let to = (to + 4).min(ops.len());
        let hunk = &ops[from..to];
        let (os, ns) = (hunk[0].1 + 1, hunk[0].2 + 1);
        let oc = hunk.iter().filter(|o| o.0 != '+').count();
        let nc = hunk.iter().filter(|o| o.0 != '-').count();
        out += &format!("@@ -{os},{oc} +{ns},{nc} @@\n");
        for o in hunk {
            out.push(o.0);
            out += o.3;
            if !o.3.ends_with('\n') {
                out += "\n\\ No newline at end of file\n";
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOOK: &str = "/Applications/Robin.app/Contents/MacOS/robin-hook";

    fn changed(e: Edit) -> String {
        match e {
            Edit::Change(t) => t,
            other => panic!("expected a change, got {other:?}"),
        }
    }

    #[test]
    fn claude_payloads_carry_no_message() {
        let v = from_claude(r#"{"session_id":"abc-1","cwd":"/Users/k/robin","hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}"#).unwrap();
        assert_eq!(v, json!({"type":"agent_event","agent":"claude","session":"abc-1","cwd":"/Users/k/robin","kind":"needs_input"}));
        let v = from_claude(r#"{"session_id":"abc-1","cwd":"/x","hook_event_name":"Stop","stop_hook_active":false}"#).unwrap();
        assert_eq!(v["kind"], "done");
        assert!(from_claude(r#"{"session_id":"abc-1","cwd":"/x","hook_event_name":"PreToolUse"}"#).is_none());
        assert!(from_claude(r#"{"session_id":"../etc","cwd":"/x","hook_event_name":"Stop"}"#).is_none(), "odd id");
        assert!(from_claude(r#"{"session_id":"a","cwd":"rel","hook_event_name":"Stop"}"#).is_none(), "relative cwd");
        assert!(from_claude("not json").is_none());
    }

    #[test]
    fn codex_payloads_carry_no_message() {
        let v = from_codex(r#"{"type":"agent-turn-complete","thread-id":"019a-b","turn-id":"t","cwd":"/Users/k/api","input-messages":["secret"],"last-assistant-message":"secret"}"#).unwrap();
        assert_eq!(v, json!({"type":"agent_event","agent":"codex","session":"019a-b","cwd":"/Users/k/api","kind":"done"}));
        assert!(!v.to_string().contains("secret"));
        assert_eq!(from_codex(r#"{"type":"approval-requested","thread-id":"a","cwd":"/x"}"#).unwrap()["kind"], "needs_input");
        assert!(from_codex(r#"{"type":"something-else","thread-id":"a","cwd":"/x"}"#).is_none());
    }

    #[test]
    fn send_to_a_missing_socket_returns_at_once() {
        let t = std::time::Instant::now();
        send(Path::new("/nonexistent/robin/agents.sock"), &json!({"type": "agent_event"}));
        assert!(t.elapsed().as_millis() < 100);
    }

    #[test]
    fn send_writes_one_frame() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.sock");
        let l = std::os::unix::net::UnixListener::bind(&p).unwrap();
        send(&p, &json!({"type": "agent_event", "kind": "done"}));
        let (mut s, _) = l.accept().unwrap();
        let mut buf = vec![];
        std::io::Read::read_to_end(&mut s, &mut buf).unwrap();
        let len = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
        assert_eq!(serde_json::from_slice::<Value>(&buf[4..4 + len]).unwrap()["kind"], "done");
    }

    const SETTINGS: &str = r#"{
  "model": "opus",
  "hooks": {
    "Notification": [
      {
        "hooks": [
          {
            "command": "bash ~/.vibemon/notify.sh permission claude_code",
            "type": "command"
          }
        ],
        "matcher": "permission_prompt"
      }
    ],
    "PreToolUse": [
      {
        "hooks": [
          {
            "command": "x",
            "type": "command"
          }
        ]
      }
    ]
  },
  "theme": "dark"
}
"#;

    #[test]
    fn claude_install_appends_and_keeps_everything_else() {
        let t = changed(claude_install(SETTINGS, Path::new(HOOK)).unwrap());
        let v: Value = serde_json::from_str(&t).unwrap();
        let before: Value = serde_json::from_str(SETTINGS).unwrap();
        // The user's own hook groups stay first and unchanged, and nothing else moved.
        assert_eq!(v["hooks"]["Notification"][0], before["hooks"]["Notification"][0]);
        assert_eq!(v["hooks"]["Notification"][1]["hooks"][0]["command"], format!("'{HOOK}' claude"));
        assert_eq!(v["hooks"]["Notification"][1]["hooks"][0]["async"], true);
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["command"], format!("'{HOOK}' claude"));
        assert_eq!(v["hooks"]["PreToolUse"], before["hooks"]["PreToolUse"]);
        assert_eq!((v["model"].as_str(), v["theme"].as_str()), (Some("opus"), Some("dark")));
        assert!(t.starts_with("{\n  \"model\": \"opus\",\n  \"hooks\": {\n    \"Notification\": [\n      {\n        \"hooks\": [\n          {\n            \"command\": \"bash"), "{t}");
        // Idempotent, and uninstall gives back the exact bytes.
        assert_eq!(claude_install(&t, Path::new(HOOK)).unwrap(), Edit::Same);
        assert_eq!(changed(claude_uninstall(&t).unwrap()), SETTINGS);
        assert_eq!(claude_uninstall(SETTINGS).unwrap(), Edit::Same);
    }

    #[test]
    fn claude_install_on_a_file_without_hooks_or_empty() {
        let s = "{\n  \"model\": \"opus\"\n}\n";
        let t = changed(claude_install(s, Path::new(HOOK)).unwrap());
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["hooks"]["Stop"][0]["hooks"][0]["timeout"], 5);
        assert_eq!(changed(claude_uninstall(&t).unwrap()), s);
        let t = changed(claude_install("", Path::new(HOOK)).unwrap());
        assert!(serde_json::from_str::<Value>(&t).unwrap()["hooks"]["Notification"].is_array());
        assert!(claude_install("[1,2]", Path::new(HOOK)).is_err());
    }

    #[test]
    fn claude_install_moves_an_old_path() {
        let t = changed(claude_install(SETTINGS, Path::new("/old/robin-hook")).unwrap());
        let t2 = changed(claude_install(&t, Path::new(HOOK)).unwrap());
        assert!(!t2.contains("/old/robin-hook") && t2.matches("robin-hook").count() == 2, "{t2}");
    }

    #[test]
    fn claude_install_on_the_real_settings_shape_roundtrips() {
        // The user's file, if there is one on this Mac, is only read here (a temp copy is what changes).
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let Ok(real) = std::fs::read_to_string(home.join(".claude/settings.json")) else { return };
        let t = changed(claude_install(&real, Path::new(HOOK)).unwrap());
        assert!(serde_json::from_str::<Value>(&t).is_ok());
        let back = match claude_uninstall(&t).unwrap() {
            Edit::Change(b) => b,
            _ => unreachable!(),
        };
        // Robin's hook may already be installed in the real file: then uninstall removes it too.
        if !real.contains("robin-hook") {
            assert_eq!(back, real);
        }
    }

    const CONFIG: &str = "notify = [\"/Apps/Sky Client\", \"turn-ended\"] # theirs\nmodel = \"gpt\"\n\n[projects.\"/x\"]\nnotify = \"not top level\"\n";

    #[test]
    fn codex_install_chains_theirs_and_uninstall_restores_it() {
        let t = changed(codex_install(CONFIG, Path::new(HOOK)).unwrap());
        assert!(t.starts_with(&format!("notify = [\"{HOOK}\", \"codex\", \"--then\", \"/Apps/Sky Client\", \"turn-ended\"] # theirs\nmodel")), "{t}");
        assert!(t.ends_with("[projects.\"/x\"]\nnotify = \"not top level\"\n"));
        assert_eq!(codex_install(&t, Path::new(HOOK)).unwrap(), Edit::Same);
        assert_eq!(changed(codex_uninstall(&t).unwrap()), CONFIG);
    }

    #[test]
    fn codex_install_without_notify_adds_a_line() {
        let c = "model = \"gpt\"\n[tui]\nnotify = true\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(t, format!("notify = [\"{HOOK}\", \"codex\"]\n{c}"));
        assert_eq!(changed(codex_uninstall(&t).unwrap()), c);
        assert_eq!(codex_uninstall(c).unwrap(), Edit::Same);
    }

    #[test]
    fn codex_install_skips_what_it_cannot_read() {
        for c in ["notify = \"a string\"\n", "notify = [\n  \"a\", # comment\n  \"b\"\n]\n", "notify = ['''x''']\n", "notify = []\n", "notify = [\"a\"] x = 1\n"] {
            assert!(matches!(codex_install(c, Path::new(HOOK)).unwrap(), Edit::Skip(_)), "{c}");
        }
        // Multi-line arrays without comments, literal strings and escapes are fine.
        let c = "notify = [\n  'C:\\x',\n  \"a\\\"b\\u0041\",\n]\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(find_notify(&t).unwrap().unwrap().items.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), [HOOK, "codex", "--then", "C:\\x", "a\"bA"]);
        assert_eq!(changed(codex_uninstall(&t).unwrap()), c);
    }

    #[test]
    fn chained_takes_what_follows_then() {
        let a: Vec<String> = ["--then", "/Apps/Sky", "turn-ended", "{json}"].iter().map(|s| s.to_string()).collect();
        let (p, rest) = chained(&a).unwrap();
        assert_eq!((p.as_str(), rest), ("/Apps/Sky", &a[2..]));
        assert!(chained(&["{json}".to_string()]).is_none());
    }

    #[test]
    fn diff_shows_only_the_change() {
        let d = diff("f", "a\nb\nc\nd\ne\nf\ng\nh\n", "a\nb\nc\nd\nX\ne\nf\ng\nh\n");
        assert_eq!(d, "--- f\n+++ f (with Robin)\n@@ -2,6 +2,7 @@\n b\n c\n d\n+X\n e\n f\n g\n");
        assert_eq!(diff("f", "a\nb\n", "a\nc\n"), "--- f\n+++ f (with Robin)\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n", "removed lines first");
    }
}
