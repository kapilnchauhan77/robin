//! A literal reply can queue a Send proposal, which needs two fresh looks and an explicit click on its card.
use super::*;

pub(in crate::hands) enum ReplyFlight {
    Review(ReplyCheck),
    Card(ReplyCheck),
    Approved(ReplyCheck),
    Sent,
}

pub(in crate::hands) struct ReplyCheck {
    composer: Composer,
    snapshot: String,
    confirmation: Option<String>,
}

#[derive(PartialEq)]
struct Composer {
    place: Place,
    bundle: String,
    document: Option<String>,
    // IDs belong to the look and the body will change. Compare the remaining field and button facts.
    controls: Vec<Element>,
}

struct ComposerLook<'a> {
    sc: &'a Screen,
    body: &'a Element,
    send: &'a Element,
    headers: [&'a Element; 4],
}

impl<'a> ComposerLook<'a> {
    fn read(t: &Task, sc: &'a Screen, recipient: &str, body_text: &str) -> Option<Self> {
        let (body, send) = reply_controls(t, sc)?;
        if full_value(body)? != body_text {
            return None;
        }
        let header = |name: &str| {
            only(sc.elements.iter().filter(|e| {
                e.label.trim_end_matches(':').eq_ignore_ascii_case(name)
                    && matches!(e.role.as_str(), "AXTextField" | "AXComboBox" | "AXTextArea")
            })).filter(|e| e.layer == Layer::Window && e.enabled && !e.secure)
        };
        let headers = [header("To")?, header("Cc")?, header("Bcc")?, header("Subject")?];
        // A text input next to a separate recipient chip can have an empty value. Require that the
        // visible recipient rows consist only of the full-value controls and their optional captions.
        let recipient_rows = &headers[..3];
        if sc.elements.iter().any(|e| {
            e.layer == Layer::Window && e.role != "AXWindow" && !recipient_rows.contains(&e)
                && recipient_rows.iter().any(|field| {
                    let overlaps_row = e.frame.y < field.frame.y + field.frame.h && field.frame.y < e.frame.y + e.frame.h;
                    overlaps_row && !(e.role == "AXStaticText" && e.value.as_deref().is_none_or(str::is_empty)
                        && e.label.trim_end_matches(':').eq_ignore_ascii_case(field.label.trim_end_matches(':')))
                })
        }) {
            return None;
        }
        let subject = full_value(headers[3])?;
        if full_value(headers[0])? != recipient || !full_value(headers[1])?.is_empty()
            || !full_value(headers[2])?.is_empty() || sc.window_title.as_deref() != Some(subject)
        {
            return None;
        }
        if !headers.iter().all(|e| visible_control(sc, e)) {
            return None;
        }
        Some(Self { sc, body, send, headers })
    }

    fn composer(&self) -> Composer {
        let controls = [self.body, self.send].into_iter().chain(self.headers).map(|e| {
            let mut e = e.clone();
            e.id.clear();
            if composer_body(&e) {
                e.value = None;
                e.value_len = 0;
            }
            e
        }).collect();
        Composer {
            place: place_of(self.sc), bundle: self.sc.bundle_id.clone().unwrap_or_default(),
            document: self.sc.document.clone(), controls,
        }
    }
}

fn reply_controls<'a>(t: &Task, sc: &'a Screen) -> Option<(&'a Element, &'a Element)> {
    if !t.ln.on || sc.task.as_deref() != Some(t.id.as_str()) || sc.elements_cut || sc.cut || sc.alert
        || sc.ax_error.is_some() || sc.settled == Some(Settled::Cap)
        || sc.pid.is_none_or(|pid| pid <= 0) || sc.window.is_none_or(|window| window <= 0)
        || sc.bundle_id.as_deref().is_none_or(str::is_empty)
        || sc.front_app.as_deref().is_none_or(|app| app.is_empty() || app == "Robin" || is_browser(app))
        || sc.elements.iter().any(|e| !matches!(e.layer, Layer::Window | Layer::Menubar) || e.dialog.is_some())
    {
        return None;
    }
    snapshot(sc)?;
    let title = sc.window_title.as_deref()?;
    if !reply_subject(title) {
        return None;
    }
    let subject = title.get(3..)?.trim_start();
    if !displayable(subject.trim(), 100)
        || ["fw:", "fwd:"].iter().any(|prefix| subject.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix)))
    {
        return None;
    }
    let body = only(sc.elements.iter().filter(|e| composer_body(e)))?;
    if !form_field(body) || only(sc.elements.iter().filter(|e| e.focused))? != body
        || sc.focused_role.as_deref().is_some_and(|role| role != body.role)
    {
        return None;
    }
    let send = only(sc.elements.iter().filter(|e| {
        e.layer == Layer::Window && is_control(&e.role) && safety::press_class(&target(e), "") == Some("send")
    }))?;
    if !send.enabled || send.secure || !send.label.eq_ignore_ascii_case("send")
        || !matches!(send.role.as_str(), "AXButton" | "AXToolbarButton")
    {
        return None;
    }
    (visible_control(sc, body) && visible_control(sc, send)).then_some((body, send))
}

fn visible_control(sc: &Screen, e: &Element) -> bool {
    !e.id.is_empty() && e.frame.w > 0.0 && e.frame.h > 0.0
        && only(sc.elements.iter().filter(|row| row.id == e.id)).is_some()
}

fn only<T>(mut rows: impl Iterator<Item = T>) -> Option<T> {
    let first = rows.next()?;
    rows.next().is_none().then_some(first)
}

fn snapshot(sc: &Screen) -> Option<&str> {
    sc.snapshot.as_deref().filter(|id| !id.is_empty() && *id != crate::ipc::FRONT_WINDOW_SNAPSHOT)
}

fn full_value(e: &Element) -> Option<&str> {
    let value = e.value.as_deref()?;
    (value.encode_utf16().count() as u64 == e.value_len).then_some(value)
}

fn reply_subject(text: &str) -> bool {
    text.get(..3).is_some_and(|prefix| prefix.eq_ignore_ascii_case("re:"))
}

fn displayable(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= limit
        && !text.chars().any(|c| c.is_control() || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'))
}

fn mailbox(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else { return false };
    text.len() <= 80 && !local.is_empty() && !local.starts_with('.') && !local.ends_with('.') && !local.contains("..")
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        && domain.contains('.') && domain.split('.').all(|label| {
            !label.is_empty() && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn current_reply(t: &Task) -> Option<&str> {
    if !t.ln.on || t.trust != Trust::User || t.tainted || t.subject.is_some() || t.ln.shortcut.is_some()
        || !t.steers.is_empty() || !t.answers.is_empty()
    {
        return None;
    }
    let goal = strip_leads(t.goal.trim().strip_prefix("Please ").unwrap_or(&t.goal));
    let reply = goal.strip_prefix("reply to ").or_else(|| goal.strip_prefix("Reply to "))?;
    (!reply.trim().is_empty() && t.wants_delivery()).then_some(reply)
}

/// The pair requires one explicit address and an exact body from the user's own words.
fn request(t: &Task) -> Option<(&str, &str)> {
    literal_request(t, current_reply(t)?)
}

fn literal_request<'a>(t: &Task, reply: &'a str) -> Option<(&'a str, &'a str)> {
    let (recipient, wording) = reply.split_once(' ')?;
    if !mailbox(recipient) {
        return None;
    }
    let body = if let Some(quoted) = wording.strip_prefix("with ") {
        quoted.strip_prefix('"')?.strip_suffix('"')?
    } else {
        let body = wording.strip_prefix("and say ")?;
        // With no quotes, accept only a single uncomplicated sentence. Other wording needs normal planning.
        let sentence = body.trim_end_matches(['.', '!', '?']);
        if !sentence.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '\'' | '’' | '-'))
            || body.len() - sentence.len() > 1
            || plain_words(sentence).iter().any(|word| matches!(word.as_str(),
                "and" | "but" | "then" | "send" | "sending" | "deliver" | "reply" | "forward"
                    | "draft" | "hold" | "wait" | "later" | "after" | "until" | "when" | "tomorrow" | "tonight"))
        {
            return None;
        }
        body
    };
    (displayable(body, 120) && !body.contains('"') && !t.copies_a_screen(body)).then_some((recipient, body))
}

pub(super) fn guidance(t: &Task, sc: &Screen) -> Option<String> {
    if t.steps.iter().any(|step| step.body_edit.is_some() || step.delivers || step.unknown) {
        return None;
    }
    let reply = current_reply(t)?;
    if let Some((recipient, body)) = literal_request(t, reply) {
        if let Some(composer) = ComposerLook::read(t, sc, recipient, "") {
            let id = composer.send.id.as_str();
            if id.strip_prefix('e').is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())) {
                return Some(format!(
                    "The user's exact reply text and recipient match this empty composer. If this is still the intended reply, write only these two lines, in order. Robin checks the edited draft before asking for approval.\ntype user {}\nclick {id}\n",
                    json!(body),
                ));
            }
        }
    }
    let (body, _) = reply_controls(t, sc)?;
    match (body.value.as_deref(), body.value_len) {
        (Some(""), 0) => Some("Verify the conversation and recipient against the user's request. Enter the intended wording with the correct source, then take a fresh look before proposing Send.\n".into()),
        (None, 0) => Some("Only edit if you can verify the draft contents, recipient and conversation against the user's request and the draft still needs the edit.\n".into()),
        _ => None,
    }
}

pub(super) fn literal_edit(t: &Task, planned: &Planned) -> bool {
    let Action::Type { text, src: Src::User } = &planned.action else { return false };
    let Some(run) = &t.run else { return false };
    if run.ran != 0 || !run.results.is_empty() || t.front_moved
        || t.steps.iter().any(|step| step.body_edit.is_some() || step.delivers || step.unknown)
    {
        return false;
    }
    let Some((recipient, body)) = request(t) else { return false };
    text == body && t.screen.as_ref().and_then(|sc| ComposerLook::read(t, sc, recipient, "")).is_some_and(|composer| {
        planned.wire["into"].as_str() == Some(composer.body.id.as_str())
            && t.text_src(Src::User, t.focus(), text) == Src::User
    })
}

pub(super) fn needs_new_delivery_look(t: &Task) -> bool {
    let Some(sc) = &t.screen else { return false };
    // A click on the empty exact-address composer cannot replace the paired draft check.
    request(t).is_some_and(|(recipient, _)| ComposerLook::read(t, sc, recipient, "").is_some())
}

impl Run {
    pub(in crate::hands) fn awaiting_literal_reply_edit(&self) -> bool {
        self.literal_reply_edit
    }
}

impl Hands {
    /// Only the model's adjacent plain click can propose Send. Keep it off the normal execution queue while the
    /// stream closes, so a failed stream or trailing commands cannot turn a partial plan into an approval.
    pub(super) fn hold_reply_click(&mut self, now: f64, out: &mut Vec<Out>) -> bool {
        let Some(t) = self.task.as_mut() else { return false };
        let Some(run) = t.run.as_ref() else { return false };
        let Some(Entry::Cmd(line, Cmd::Click { at: At::El(id), how: Press::Single, mods })) = run.queue.front() else { return false };
        let Some((recipient, _)) = request(t) else { return false };
        let Some(sc) = t.screen.as_ref() else { return false };
        let Some(composer) = ComposerLook::read(t, sc, recipient, "") else { return false };
        if !mods.is_empty() || *id != composer.send.id {
            return false;
        }
        let adjacent = match run.results.as_slice() {
            [(edit, Did::Ok)] => edit.checked_add(1) == Some(*line),
            [(edit, Did::Ok), (confirm, Did::Ok)] => t.ln.confirm.is_some()
                && edit.checked_add(1) == Some(*confirm) && confirm.checked_add(1) == Some(*line),
            _ => false,
        };
        if !run.abort && run.prose == 0 && run.queue.len() == 1 && adjacent
            && !t.front_moved && !run.look_next
        {
            if run.stream == Stream::Open {
                return true;
            }
            if run.stream == Stream::Closed {
                t.ln.reply_flight = Some(ReplyFlight::Review(ReplyCheck {
                    composer: composer.composer(), snapshot: snapshot(sc).unwrap().into(),
                    confirmation: t.ln.confirm.take(),
                }));
                t.ln.lines += 1;
                t.run.as_mut().unwrap().queue.pop_front();
                self.finish_batch(now, out);
                return true;
            }
        }
        t.clear_queue();
        self.finish_batch(now, out);
        true
    }

    pub(in crate::hands) fn stop_paired_reply(&mut self, now: f64, out: &mut Vec<Out>) {
        self.end(now, "stopped", "reply_changed", Some(("I couldn't verify the draft for Send. Review it in your mail app.", true)), out);
    }

    pub(in crate::hands) fn look_after_reply_approval(&mut self, now: f64, disturbed: bool, out: &mut Vec<Out>) {
        let t = self.task.as_mut().unwrap();
        let Some(ReplyFlight::Card(check)) = t.ln.reply_flight.take() else { return };
        if disturbed {
            return self.stop_paired_reply(now, out);
        }
        t.ln.reply_flight = Some(ReplyFlight::Approved(check));
        self.look(now, out);
    }

    pub(super) fn check_reply_look(&mut self, now: f64, out: &mut Vec<Out>) {
        let t = self.task.as_mut().unwrap();
        let (mut check, approved) = match t.ln.reply_flight.take() {
            Some(ReplyFlight::Review(check)) => (check, false),
            Some(ReplyFlight::Approved(check)) => (check, true),
            _ => return,
        };
        if now >= t.deadline || now >= t.budget_end || t.front_moved || t.delivery_issue().is_some()
            || self.front_app.as_ref().is_some_and(|app| *app != check.composer.place.app)
        {
            return self.stop_paired_reply(now, out);
        }
        let allowed = (ACTIONS_PER_TURN * (self.cfg.max_steps + t.ln.extra_turns)).min(MAX_ACTIONS_TOTAL);
        if t.actions >= allowed {
            return self.limit(now, LimitBy::Actions, out);
        }
        let Some((recipient, body)) = request(t) else { return self.stop_paired_reply(now, out) };
        let Some(sc) = t.screen.as_ref() else { return self.stop_paired_reply(now, out) };
        let Some(composer) = ComposerLook::read(t, sc, recipient, body) else { return self.stop_paired_reply(now, out) };
        if snapshot(sc) == Some(check.snapshot.as_str()) || composer.composer() != check.composer {
            return self.stop_paired_reply(now, out);
        }
        let action = Action::Press { el: composer.send.id.clone() };
        let text = (!approved).then(|| {
            let subject = composer.headers[3].value.as_deref().unwrap_or_default();
            let mut text = format!("Send this reply to {recipient}?\nSubject: {subject}\n\n{body}\n\nClick “Send”.");
            if let Some(confirmation) = &check.confirmation {
                text.push('\n');
                text.push_str(confirmation);
            }
            text
        });
        check.snapshot = snapshot(sc).unwrap().into();
        // Check again with the current rules and the new element binding, both before the card and after approval.
        self.reread_rules();
        match self.check(action) {
            Checked::Ask(planned, _) if planned.delivers => {
                let t = self.task.as_mut().unwrap();
                if let Some(text) = text {
                    t.ln.reply_flight = Some(ReplyFlight::Card(check));
                    self.ask_line_action(now, planned, text, "Send".into(), out);
                } else {
                    t.ln.reply_flight = Some(ReplyFlight::Sent);
                    t.run = t.screen.as_ref().map(Run::new);
                    self.execute(now, planned, out);
                }
            }
            Checked::Ignored => self.end(now, "stopped", "ignored_app", Some((ERR_IGNORED, false)), out),
            Checked::Refuse(Why::Rule) => self.end(now, "failed", Why::Rule.code(), Some((ERR_RULE, true)), out),
            Checked::Refuse(w) => self.end(now, "failed", w.code(), Some((ERR_SECURE, true)), out),
            _ => self.stop_paired_reply(now, out),
        }
    }

    pub(in crate::hands) fn finish_reply_send(&mut self, now: f64, out: &mut Vec<Out>) {
        // Acknowledging a button press doesn't prove delivery. End without another planner action either way.
        let confirmed_failure = self.task.as_ref().and_then(|t| t.steps.last()).is_some_and(|step| !step.ok && !step.unknown);
        if confirmed_failure {
            self.end(now, "failed", "action_failed", Some((QUICK_FAILED, true)), out);
        } else {
            self.end(now, "failed", "unproven", Some(("I couldn't verify the reply was sent. Check your mail before sending it again.", true)), out);
        }
    }
}
