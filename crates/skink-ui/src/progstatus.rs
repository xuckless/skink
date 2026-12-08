//! What Skink tells the terminal it runs in with the Program Status Protocol
//! (OSC 7501; on for Rex): idle, working (an AI turn, a package install),
//! blocked on an agent's permission question, done (an AI answer the user
//! has not looked at). Programs in Skink's terminal tabs report to Skink
//! (skink-term keeps their records); their most urgent record is passed on
//! as a child record, so a waiting agent shows up in Rex even inside Skink.
//! Spec: <https://www.superlogical.com/rex/docs/build/program-status>.

use crate::{App, Tab};
use skink_term::{Need, State, Status, base64};
use std::fmt::Write;

/// An AI turn that ended while the user was away.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    #[default]
    Nothing,
    Unseen,
}

/// What Skink itself is doing.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum Doing {
    #[default]
    Idle,
    /// An AI request or agent turn is running.
    Answering,
    Installing,
    /// An agent waits for permission to do this.
    Asking(String),
}

/// Records last sent, what Skink was doing then, and whether an answer
/// waits to be seen.
#[derive(Debug, Default)]
pub struct Reporter {
    sent: Vec<Status>,
    doing: Doing,
    pub finished: Finished,
}

const APP: &str = "skink";

/// One line of at most `max` bytes, with no control characters.
fn line(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().map(|c| if c.is_control() { ' ' } else { c }) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

fn sequence(s: &Status) -> String {
    let mut b = String::from("\x1b]7501;state=");
    b.push_str(match s.state {
        State::Idle => "idle",
        State::Working { .. } => "working",
        State::Blocked { .. } => "blocked",
        State::Done => "done",
        State::Error => "error",
    });
    if let State::Blocked { need: Some(n), .. } = s.state {
        b.push_str(match n {
            Need::Permission => ":kind=permission",
            Need::Question => ":kind=question",
            Need::Auth => ":kind=auth",
        });
    }
    if let State::Working { progress: Some(p) }
    | State::Blocked {
        progress: Some(p), ..
    } = s.state
    {
        let _ = write!(b, ":progress={p}");
    }
    if !s.id.is_empty() {
        let _ = write!(b, ":id={}", s.id);
    }
    if let Some(a) = &s.app {
        let _ = write!(b, ":app={a}");
    }
    if let Some(t) = &s.title {
        let _ = write!(b, ":title={}", base64::encode(line(t, 192).as_bytes()));
    }
    if let Some(m) = &s.msg {
        let _ = write!(b, ":msg={}", base64::encode(line(m, 2048).as_bytes()));
    }
    b.push_str("\x1b\\");
    b
}

/// `state=clear` for `id` (all records when empty).
fn clear(id: &str) -> String {
    match id {
        "" => "\x1b]7501;state=clear\x1b\\".into(),
        id => format!("\x1b]7501;state=clear:id={id}\x1b\\"),
    }
}

impl Reporter {
    /// The sequences that bring the terminal from what it was last told to
    /// `now`.
    fn update(&mut self, now: Vec<Status>) -> String {
        let mut out = String::new();
        for gone in self
            .sent
            .iter()
            .filter(|s| !now.iter().any(|n| n.id == s.id))
        {
            out.push_str(&clear(&gone.id));
        }
        for s in now.iter().filter(|s| !self.sent.contains(s)) {
            out.push_str(&sequence(s));
        }
        self.sent = now;
        out
    }

    /// Everything goes when Skink ends.
    pub fn close(&mut self) -> String {
        match std::mem::take(&mut self.sent).is_empty() {
            true => String::new(),
            false => clear(""),
        }
    }
}

impl App {
    /// Skink's own record.
    fn own_status(&mut self) -> Status {
        let doing = if let Some(req) = self.ai.permissions.front() {
            Doing::Asking(req.tool.title.clone().unwrap_or_default())
        } else if self.ai.working() {
            Doing::Answering
        } else if self.installing() {
            Doing::Installing
        } else {
            Doing::Idle
        };
        if self.status.doing == Doing::Answering && doing == Doing::Idle {
            self.status.finished = Finished::Unseen;
        }
        let (state, msg) = match (&doing, self.status.finished) {
            (Doing::Asking(what), _) => (
                State::Blocked {
                    need: Some(Need::Permission),
                    progress: None,
                },
                format!("The agent asks to {what}").trim().to_owned(),
            ),
            (Doing::Answering, _) => (
                State::Working { progress: None },
                "The AI is working".into(),
            ),
            (Doing::Installing, _) => (
                State::Working { progress: None },
                "Installing packages".into(),
            ),
            (Doing::Idle, Finished::Unseen) => (State::Done, "The AI has answered".into()),
            (Doing::Idle, Finished::Nothing) => (State::Idle, String::new()),
        };
        self.status.doing = doing;
        Status {
            id: String::new(),
            state,
            app: Some(APP.to_owned()),
            title: None,
            msg: (!msg.is_empty()).then_some(msg),
        }
    }

    /// What to send this frame (nothing when unchanged).
    pub(crate) fn status_reports(&mut self) -> String {
        let mut now = vec![self.own_status()];
        for tab in &self.tabs {
            let Tab::Term(p) = tab else { continue };
            let (Some(top), Some(pid)) = (skink_term::most_urgent(&p.status), p.term.process_id())
            else {
                continue;
            };
            if top.state == State::Idle {
                continue;
            }
            now.push(Status {
                id: format!("t{pid}"),
                title: Some(p.title().to_owned()),
                ..top.clone()
            });
        }
        self.status.update(now)
    }

    /// A key or click: whatever finished has been seen.
    pub(crate) fn status_seen(&mut self) {
        self.status.finished = Finished::Nothing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_changes_and_clears_what_went() {
        let mut r = Reporter::default();
        let rec = |id: &str, state| Status {
            id: id.into(),
            state,
            app: Some("skink".into()),
            title: None,
            msg: Some("a\nb".into()),
        };
        let first = r.update(vec![rec("", State::Idle)]);
        assert_eq!(first, "\x1b]7501;state=idle:app=skink:msg=YSBi\x1b\\");
        assert_eq!(r.update(vec![rec("", State::Idle)]), "", "unchanged");
        let blocked = State::Blocked {
            need: Some(Need::Permission),
            progress: Some(5),
        };
        let out = r.update(vec![rec("", State::Idle), rec("t9", blocked)]);
        assert_eq!(
            out,
            "\x1b]7501;state=blocked:kind=permission:progress=5:id=t9:app=skink:msg=YSBi\x1b\\"
        );
        let out = r.update(vec![rec("", State::Idle)]);
        assert_eq!(out, "\x1b]7501;state=clear:id=t9\x1b\\");
        assert_eq!(r.close(), "\x1b]7501;state=clear\x1b\\");
        assert_eq!(r.close(), "");
        assert_eq!(line("ééé", 5), "éé");
    }
}
