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

/// The Claude Code notifications that mean the user must act: a permission prompt or a question (an MCP elicitation).
/// An idle reminder or a sign-in notice is not one.
pub const CLAUDE_NEEDS: [&str; 2] = ["permission_prompt", "elicitation_dialog"];

/// A Claude Code hook's stdin (`session_id`, `cwd`, `hook_event_name`, `notification_type`): a `Notification` of a
/// `CLAUDE_NEEDS` type is input needed, `Stop` a finished turn. Anything else, or a malformed payload, sends nothing.
/// The message field is never read.
pub fn from_claude(stdin: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(stdin).ok()?;
    let kind = match v["hook_event_name"].as_str()? {
        "Notification" if v["notification_type"].as_str().is_some_and(|t| CLAUDE_NEEDS.contains(&t)) => "needs_input",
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

/// The file's line ending: CRLF when it has one, else LF. Added lines use it.
fn nl(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// `v` pretty-printed (2 spaces), every line after the first indented by `ind`, lines ended by `nl`.
fn pretty(v: &Value, ind: &str, nl: &str) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default().replace('\n', &format!("{nl}{ind}"))
}

/// Adds `item` (already indented text) at the end of the object or array `text[s..e]`.
fn append(text: &str, s: usize, e: usize, last_end: Option<usize>, first_start: Option<usize>, item: impl Fn(&str) -> String) -> String {
    let nl = nl(text);
    match (last_end, first_start) {
        (Some(le), Some(fs)) => {
            let ind = line_indent(text, fs);
            format!("{},{nl}{ind}{}{}", &text[..le], item(&ind), &text[le..])
        }
        _ => {
            let outer = line_indent(text, s);
            let ind = format!("{outer}  ");
            let open = &text[s..s + 1];
            let close = &text[e - 1..e];
            format!("{}{open}{nl}{ind}{}{nl}{outer}{close}{}", &text[..s], item(&ind), &text[e..])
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

/// `settings.json` without Robin's hook groups. Removes an event list that only Robin filled; `hooks` itself stays,
/// so a `"hooks": {}` that was there before install is still there.
pub fn claude_uninstall(text: &str) -> Result<Edit, String> {
    let mut t = text.to_string();
    if t.trim().is_empty() {
        return Ok(Edit::Same);
    }
    loop {
        let top = members(&t, 0, t.len())?;
        let Some((_, hs, he)) = top.iter().find(|m| m.0 == "hooks").cloned() else { break };
        let ev = members(&t, hs, he)?;
        let mut changed = false;
        for (ei, (name, s, e)) in ev.iter().enumerate() {
            if !CLAUDE_EVENTS.contains(&name.as_str()) {
                continue;
            }
            let els = elements(&t, *s, *e)?;
            let Some(i) = els.iter().position(|(a, b)| serde_json::from_str::<Value>(&t[*a..*b]).is_ok_and(|v| is_ours_group(&v))) else { continue };
            t = if els.len() == 1 {
                remove_member(&t, &ev, ei)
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
    let hooks = json!([{"type": "command", "command": claude_command(hook), "async": true, "timeout": 5}]);
    let mut t = if base.trim().is_empty() { "{}\n".to_string() } else { base };
    let nl = nl(&t);
    for name in CLAUDE_EVENTS {
        // Only the notifications that need the user (`CLAUDE_NEEDS`) run the hook at all.
        let group = if name == "Notification" { json!({"matcher": CLAUDE_NEEDS.join("|"), "hooks": hooks}) } else { json!({"hooks": hooks}) };
        let top = members(&t, 0, t.len())?;
        let (os, oe) = object_span(&t)?;
        t = match top.iter().find(|m| m.0 == "hooks") {
            None => {
                append(&t, os, oe, top.last().map(|m| m.2), top.first().map(|m| key_start(&t, m.1)), |ind| format!("\"hooks\": {}", pretty(&json!({ name: [group.clone()] }), ind, nl)))
            }
            Some((_, hs, he)) => {
                if !t[*hs..].starts_with('{') {
                    return Err("\"hooks\" is not an object".into());
                }
                let ev = members(&t, *hs, *he)?;
                match ev.iter().find(|m| m.0 == name) {
                    None => append(&t, *hs, *he, ev.last().map(|m| m.2), ev.first().map(|m| key_start(&t, m.1)), |ind| {
                        format!("\"{name}\": {}", pretty(&json!([group.clone()]), ind, nl))
                    }),
                    Some((_, s, e)) => {
                        if !t[*s..].starts_with('[') {
                            return Err(format!("\"hooks.{name}\" is not a list"));
                        }
                        let els = elements(&t, *s, *e)?;
                        append(&t, *s, *e, els.last().map(|x| x.1), els.first().map(|x| x.0), |ind| pretty(&group, ind, nl))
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

/// The root `notify` of a config: the statement's line span, the array's `[`, and each string with its span. Found by
/// `toml_edit`, so a `notify = …` inside a multi-line string or a table is never taken for it.
#[derive(Debug, PartialEq)]
struct Notify {
    line: (usize, usize),
    open: usize,
    items: Vec<(String, usize, usize)>,
}

fn root_notify(text: &str) -> Result<Option<Notify>, String> {
    let doc = toml_edit::ImDocument::parse(text).map_err(|_| "config.toml does not parse as TOML".to_string())?;
    let Some((key, item)) = doc.as_table().get_key_value("notify") else { return Ok(None) };
    let arr = item.as_array().ok_or("notify is not a list")?;
    let span = arr.span().or_else(|| item.span()).ok_or("notify has no position")?;
    let ks = key.span().ok_or("notify has no position")?;
    let mut items = vec![];
    for v in arr.iter() {
        let s = v.as_str().ok_or("notify has something other than strings")?;
        let sp = v.span().ok_or("notify has no position")?;
        items.push((s.to_string(), sp.start, sp.end));
    }
    if text.as_bytes().get(span.start) != Some(&b'[') {
        return Err("notify is not a plain list".into());
    }
    // A statement Robin removes whole must have its lines to itself.
    let line_start = text[..ks.start].rfind('\n').map_or(0, |i| i + 1);
    if !text[line_start..ks.start].trim().is_empty() {
        return Err("notify shares its line with something else".into());
    }
    let eol = text[span.end..].find('\n').map_or(text.len(), |n| span.end + n + 1);
    let tail = text[span.end..eol].trim();
    if !(tail.is_empty() || tail.starts_with('#')) {
        return Err("notify is followed by something on its line".into());
    }
    Ok(Some(Notify { line: (line_start, eol), open: span.start, items }))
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

/// The root `notify` strings of `text` (None without one). The check every edit must pass.
fn notify_strings(text: &str) -> Result<Option<Vec<String>>, String> {
    Ok(root_notify(text)?.map(|n| n.items.into_iter().map(|i| i.0).collect()))
}

/// `config.toml` without Robin's `notify`: the user's own command comes back exactly as it was.
pub fn codex_uninstall(text: &str) -> Result<Edit, String> {
    let Some(n) = root_notify(text)? else { return Ok(Edit::Same) };
    if !is_ours_notify(&n) {
        return Ok(Edit::Same);
    }
    let theirs: Option<Vec<String>> = (n.items.len() > 3 && n.items[2].0 == "--then").then(|| n.items[3..].iter().map(|i| i.0.clone()).collect());
    let t = match &theirs {
        // Exactly what install put after `[`: Robin's two strings, `"--then"` and one ", ".
        Some(_) => {
            let then = &n.items[2];
            let end = if text[then.2..].starts_with(", ") { then.2 + 2 } else { then.2 };
            format!("{}{}", &text[..n.open + 1], &text[end..])
        }
        None => format!("{}{}", &text[..n.line.0], &text[n.line.1..]),
    };
    if notify_strings(&t)? != theirs {
        return Err("the result would not be the user's own notify".into());
    }
    Ok(Edit::Change(t))
}

/// `config.toml` with Robin's `notify`, at the root. A `notify` of the user's is kept and chained: Robin's hook runs
/// it with the same arguments (`--then`). A config that does not parse, a `notify` that is not a list of strings, or a
/// result that does not parse back to exactly the expected root `notify` is reported and left alone.
pub fn codex_install(text: &str, hook: &Path) -> Result<Edit, String> {
    let base = match codex_uninstall(text) {
        Ok(Edit::Change(t)) => t,
        Ok(_) => text.to_string(),
        Err(e) => return Ok(Edit::Skip(e)),
    };
    let h = hook.to_string_lossy().into_owned();
    let ours = format!("{}, \"codex\"", toml_str(&h));
    let (t, want) = match root_notify(&base) {
        Err(e) => return Ok(Edit::Skip(e)),
        Ok(None) => (format!("notify = [{ours}]{}{base}", nl(&base)), vec![h, "codex".into()]),
        Ok(Some(n)) if n.items.is_empty() => return Ok(Edit::Skip("notify is an empty list".into())),
        Ok(Some(n)) => {
            let mut want = vec![h, "codex".into(), "--then".into()];
            want.extend(n.items.iter().map(|i| i.0.clone()));
            (format!("{}{ours}, \"--then\", {}", &base[..n.open + 1], &base[n.open + 1..]), want)
        }
    };
    match notify_strings(&t) {
        Ok(Some(got)) if got == want => {}
        _ => return Ok(Edit::Skip("the edited config would not have exactly Robin's notify at the root".into())),
    }
    Ok(if t == text { Edit::Same } else { Edit::Change(t) })
}

/// The installed config chains a `notify` of the user's.
pub fn codex_chains(text: &str) -> bool {
    root_notify(text).ok().flatten().is_some_and(|n| is_ours_notify(&n) && n.items.get(2).is_some_and(|i| i.0 == "--then"))
}

// MARK: status

/// The program of a command as [`claude_command`] writes it. None for one the user wrote another way.
fn claude_program(cmd: &str) -> Option<PathBuf> {
    let quoted = cmd.trim_end().strip_suffix(" claude")?.strip_prefix('\'')?.strip_suffix('\'')?;
    Some(quoted.replace(r"'\''", "'").into())
}

/// `settings.json` has Robin's hook, for every event, and `there` says yes to its program. None when it is not a JSON
/// object.
pub fn claude_has(text: &str, there: impl Fn(&Path) -> bool) -> Option<bool> {
    if text.trim().is_empty() {
        return Some(false);
    }
    let v: Value = serde_json::from_str(text).ok().filter(Value::is_object)?;
    let runs = |g: &Value| {
        let mut programs = g["hooks"].as_array().into_iter().flatten().filter_map(|x| claude_program(x["command"].as_str()?));
        is_ours_group(g) && programs.all(|p| there(&p))
    };
    Some(CLAUDE_EVENTS.iter().all(|e| v["hooks"][*e].as_array().is_some_and(|g| g.iter().any(runs))))
}

/// `config.toml` has Robin's `notify`, and `there` says yes to its program. None when it is not TOML. A `notify` that
/// install would leave alone is not Robin's, so the answer is no.
pub fn codex_has(text: &str, there: impl Fn(&Path) -> bool) -> Option<bool> {
    let doc = toml_edit::ImDocument::parse(text).ok()?;
    let at = |i: usize| doc.as_table().get("notify")?.as_array()?.get(i)?.as_str();
    Some(at(0).is_some_and(|p| p.ends_with("/robin-hook") && there(Path::new(p))) && at(1) == Some("codex"))
}

// MARK: files

/// The hook is inside /Applications or ~/Applications.
pub fn in_applications(hook: &Path, home: &Path) -> bool {
    hook.starts_with("/Applications") || hook.starts_with(home.join("Applications"))
}

/// `robin-hook` may only be installed from Robin.app in /Applications, ~/Applications or the repo's `build/`: never
/// from a translocated copy (macOS moves a quarantined app that was opened in place) whose path goes away.
pub fn hook_path_ok(hook: &Path, home: &Path) -> Result<(), String> {
    let s = hook.to_string_lossy();
    if s.contains("/AppTranslocation/") {
        return Err("Robin is running from a translocated copy. Move Robin.app to /Applications, open it once, then install again".into());
    }
    let ok = in_applications(hook, home) || s.contains("/build/Robin.app/Contents/MacOS/");
    if ok {
        Ok(())
    } else {
        Err(format!("robin-hook must be inside Robin.app in /Applications, ~/Applications or the repo's build/ folder (it is at {s})"))
    }
}

/// The text of a settings file; empty when there is none. Any other failure (no permission, not UTF-8) is an error, so
/// the installer never takes a file it cannot read for an empty one and writes over it.
pub fn read_file(path: &Path) -> std::io::Result<String> {
    std::fs::read_to_string(path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(String::new()) } else { Err(e) })
}

/// Writes `after` to the real file behind `path` (a symlink is followed and stays a symlink). The old text goes to a
/// new `<file>.robin-backup-<secs>[-n]` (0600, never overwriting one), the new text through a 0600 temp file created
/// with `create_new`, given the file's own permissions, then renamed into place. Returns the file written and the
/// backup.
pub fn write_file(path: &Path, before: &str, after: &str) -> std::io::Result<(PathBuf, Option<PathBuf>)> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let create = |p: &Path| std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p);
    let meta = std::fs::metadata(&real).ok();
    let mut backup = None;
    if meta.is_some() {
        for n in 0..100 {
            let b = real.with_file_name(if n == 0 { format!("{name}.robin-backup-{secs}") } else { format!("{name}.robin-backup-{secs}-{n}") });
            match create(&b) {
                Ok(mut f) => {
                    f.write_all(before.as_bytes())?;
                    backup = Some(b);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        if backup.is_none() {
            return Err(std::io::Error::other("no free backup name"));
        }
    }
    if let Some(dir) = real.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = real.with_file_name(format!(".{name}.robin-tmp-{secs}-{}", std::process::id()));
    let mut f = create(&tmp)?;
    let done = f.write_all(after.as_bytes()).and_then(|_| f.sync_all()).and_then(|_| match &meta {
        Some(m) => std::fs::set_permissions(&tmp, m.permissions()),
        None => Ok(()),
    });
    if let Err(e) = done.and_then(|_| std::fs::rename(&tmp, &real)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok((real, backup))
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
        let v = from_claude(r#"{"session_id":"abc-1","cwd":"/Users/k/robin","hook_event_name":"Notification","notification_type":"permission_prompt","message":"Claude needs your permission to use Bash"}"#).unwrap();
        assert_eq!(v, json!({"type":"agent_event","agent":"claude","session":"abc-1","cwd":"/Users/k/robin","kind":"needs_input"}));
        let v = from_claude(r#"{"session_id":"abc-1","cwd":"/x","hook_event_name":"Stop","stop_hook_active":false}"#).unwrap();
        assert_eq!(v["kind"], "done");
        assert!(from_claude(r#"{"session_id":"abc-1","cwd":"/x","hook_event_name":"PreToolUse"}"#).is_none());
        // Only a permission prompt or a question needs the user: not an idle reminder, a sign-in notice or an unknown kind.
        assert_eq!(from_claude(r#"{"session_id":"a","cwd":"/x","hook_event_name":"Notification","notification_type":"elicitation_dialog"}"#).unwrap()["kind"], "needs_input");
        for t in [r#","notification_type":"idle_prompt""#, r#","notification_type":"auth_success""#, ""] {
            assert!(from_claude(&format!(r#"{{"session_id":"a","cwd":"/x","hook_event_name":"Notification"{t}}}"#)).is_none(), "{t}");
        }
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
        assert_eq!(v["hooks"]["Notification"][1]["matcher"], "permission_prompt|elicitation_dialog");
        assert!(v["hooks"]["Stop"][0].get("matcher").is_none());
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
        // `hooks` stays, empty: Robin cannot tell it apart from one the user had.
        assert_eq!(changed(claude_uninstall(&t).unwrap()), "{\n  \"model\": \"opus\",\n  \"hooks\": {}\n}\n");
        let t = changed(claude_install("", Path::new(HOOK)).unwrap());
        assert!(serde_json::from_str::<Value>(&t).unwrap()["hooks"]["Notification"].is_array());
        assert!(claude_install("[1,2]", Path::new(HOOK)).is_err());
    }

    #[test]
    fn claude_uninstall_keeps_an_empty_hooks_the_user_had() {
        let s = "{\n  \"hooks\": {},\n  \"model\": \"opus\"\n}\n";
        let t = changed(claude_install(s, Path::new(HOOK)).unwrap());
        assert_eq!(changed(claude_uninstall(&t).unwrap()), s);
    }

    #[test]
    fn claude_install_keeps_crlf() {
        let s = SETTINGS.replace('\n', "\r\n");
        let t = changed(claude_install(&s, Path::new(HOOK)).unwrap());
        assert!(!t.replace("\r\n", "").contains('\n'), "every added line ends in CRLF");
        assert!(serde_json::from_str::<Value>(&t).is_ok());
        assert_eq!(changed(claude_uninstall(&t).unwrap()), s);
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

    fn strings(t: &str) -> Vec<String> {
        notify_strings(t).unwrap().unwrap()
    }

    #[test]
    fn codex_install_skips_what_it_cannot_read() {
        for c in ["notify = \"a string\"\n", "notify = []\n", "notify = [\"a\"] x = 1\n", "notify.x = 1\n", "not toml [\n", "notify = [1, 2]\n", "x = 1; notify = [\"a\"]\n"] {
            assert!(matches!(codex_install(c, Path::new(HOOK)).unwrap(), Edit::Skip(_)), "{c}");
        }
        // Multi-line arrays, comments in them, literal and multi-line strings and escapes are fine.
        let c = "notify = [\n  'C:\\x', # theirs\n  \"a\\\"b\\u0041\",\n  '''z''',\n]\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(strings(&t), [HOOK, "codex", "--then", "C:\\x", "a\"bA", "z"]);
        assert_eq!(changed(codex_uninstall(&t).unwrap()), c);
    }

    #[test]
    fn codex_install_finds_only_the_root_notify() {
        // `[` lines and `notify =` inside a multi-line string are text, not TOML.
        let c = "model = \"\"\"\n[fake]\nnotify = [\"x\"]\n\"\"\"\nnotify = [\"a\", \"b\"]\n[tui]\nnotify = true\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(strings(&t), [HOOK, "codex", "--then", "a", "b"]);
        assert!(t.contains("[fake]\nnotify = [\"x\"]\n"), "the string is untouched");
        assert_eq!(changed(codex_uninstall(&t).unwrap()), c);
        // With `notify =` only inside a string, Robin's goes at the top, and only one root notify results.
        let c = "prompt = '''\nnotify = [\"x\"]\n'''\n[tui]\nx = 1\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(strings(&t), [HOOK, "codex"]);
        assert_eq!(changed(codex_uninstall(&t).unwrap()), c);
    }

    #[test]
    fn codex_install_keeps_crlf() {
        let c = "model = \"gpt\"\r\n";
        let t = changed(codex_install(c, Path::new(HOOK)).unwrap());
        assert_eq!(t, format!("notify = [\"{HOOK}\", \"codex\"]\r\n{c}"));
    }

    #[test]
    fn hook_path_must_be_the_installed_app() {
        let home = Path::new("/Users/k");
        assert!(hook_path_ok(Path::new("/Applications/Robin.app/Contents/MacOS/robin-hook"), home).is_ok());
        assert!(hook_path_ok(Path::new("/Users/k/Applications/Robin.app/Contents/MacOS/robin-hook"), home).is_ok());
        assert!(hook_path_ok(Path::new("/Users/k/robin/build/Robin.app/Contents/MacOS/robin-hook"), home).is_ok());
        assert!(hook_path_ok(Path::new("/private/var/folders/x/T/AppTranslocation/ABC/d/Robin.app/Contents/MacOS/robin-hook"), home).unwrap_err().contains("translocated"));
        assert!(hook_path_ok(Path::new("/Users/k/Downloads/Robin.app/Contents/MacOS/robin-hook"), home).is_err());
        assert!(hook_path_ok(Path::new("/Users/k/robin/target/debug/robin-hook"), home).is_err());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_an_empty_one() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("settings.json");
        assert_eq!(read_file(&p).unwrap(), "");
        std::fs::write(&p, b"{\"model\":\"\xff\"}").unwrap();
        assert!(read_file(&p).is_err());
    }

    #[test]
    fn write_file_follows_a_symlink_and_keeps_private_backups() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real.json");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        let link = d.path().join("settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let (written, b1) = write_file(&link, "old", "new").unwrap();
        assert_eq!(written, std::fs::canonicalize(&real).unwrap());
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link stays a link");
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o644, "the file keeps its mode");
        let b1 = b1.unwrap();
        assert_eq!(std::fs::read_to_string(&b1).unwrap(), "old");
        assert_eq!(std::fs::metadata(&b1).unwrap().permissions().mode() & 0o777, 0o600);
        let (_, b2) = write_file(&link, "new", "newer").unwrap();
        assert_ne!(b2.unwrap(), b1, "a second backup never overwrites the first");
        assert!(!std::fs::read_dir(d.path()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("robin-tmp")));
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
