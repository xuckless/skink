//! Program Status Protocol (OSC 7501, revision 0.4): what the programs in a
//! terminal say they are doing (idle, working, blocked on the user, done,
//! failed). Spec: <https://www.superlogical.com/rex/docs/build/program-status>.
//!
//! The terminal keeps one record per id; each report replaces its record
//! whole. Everything here is untrusted program output: reports that break a
//! limit, fail to decode or carry control characters are dropped whole.

/// What a blocked program waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Permission,
    Question,
    Auth,
}

/// A record's state. Ordered by how much it wants the user (see
/// [`State::urgency`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    /// `progress` 0-100, `None` when indeterminate.
    Working {
        progress: Option<u8>,
    },
    Blocked {
        need: Option<Need>,
        progress: Option<u8>,
    },
    Done,
    Error,
}

impl State {
    /// Blocked first, then failed, working, done and idle.
    pub fn urgency(self) -> u8 {
        match self {
            State::Blocked { .. } => 4,
            State::Error => 3,
            State::Working { .. } => 2,
            State::Done => 1,
            State::Idle => 0,
        }
    }

    /// Working and blocked end with the process or at the next prompt.
    fn transient(self) -> bool {
        matches!(self, State::Working { .. } | State::Blocked { .. })
    }

    /// Done and error wait until the user has looked.
    fn unseen(self) -> bool {
        matches!(self, State::Done | State::Error)
    }
}

/// One record: the keys of the last report with its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Empty for the root record; `a/b` paths otherwise.
    pub id: String,
    pub state: State,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

/// Records kept per terminal (the spec's floor; the least recently updated
/// one goes first).
const MAX_RECORDS: usize = 64;
const MAX_BODY: usize = 4096 - b"\x1b]7501;\x1b\\".len();

/// A terminal's records, oldest update first.
#[derive(Debug, Default)]
pub(crate) struct Records {
    list: Vec<Status>,
}

/// What a `7501` body asked for.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Report {
    /// `?`: answer with [`QUERY_REPLY`].
    Query,
    Applied,
    Ignored,
}

/// The answer to `OSC 7501 ; ? ST`: every state and kind is known.
pub(crate) const QUERY_REPLY: &[u8] = b"\x1b]7501;?\x1b\\";

impl Records {
    pub fn report(&mut self, body: &[u8]) -> Report {
        if body == b"?" {
            return Report::Query;
        }
        match parse(body) {
            Some(Parsed::Clear(id)) => {
                self.list.retain(|r| !within(&r.id, &id));
                Report::Applied
            }
            Some(Parsed::Set(s)) => {
                self.list.retain(|r| r.id != s.id);
                if self.list.len() == MAX_RECORDS {
                    self.list.remove(0);
                }
                self.list.push(s);
                Report::Applied
            }
            None => Report::Ignored,
        }
    }

    /// A new shell prompt (OSC 133 A) or the process ended: working and
    /// blocked records go; idle ones too (the spec allows it).
    pub fn settle(&mut self) {
        self.list
            .retain(|r| !r.state.transient() && r.state != State::Idle);
    }

    /// A full reset (RIS).
    pub fn reset(&mut self) {
        self.list.clear();
    }

    /// The user came back: done and error have been seen.
    pub fn seen(&mut self) {
        self.list.retain(|r| !r.state.unseen());
    }

    /// Every record, `app` filled in from the nearest ancestor that has one.
    pub fn all(&self, alive: bool) -> Vec<Status> {
        self.list
            .iter()
            .filter(|r| alive || !r.state.transient())
            .map(|r| Status {
                app: r.app.clone().or_else(|| self.inherited_app(&r.id)),
                ..r.clone()
            })
            .collect()
    }

    fn inherited_app(&self, id: &str) -> Option<String> {
        let mut at = id;
        while !at.is_empty() {
            at = at.rfind('/').map_or("", |i| &at[..i]);
            if let Some(app) = self
                .list
                .iter()
                .find(|r| r.id == at)
                .and_then(|r| r.app.clone())
            {
                return Some(app);
            }
        }
        None
    }
}

/// The most urgent record (latest wins a tie).
pub fn most_urgent(list: &[Status]) -> Option<&Status> {
    list.iter().rev().max_by_key(|r| r.state.urgency())
}

/// `id` is `of` or beneath it (everything is beneath the root).
fn within(id: &str, of: &str) -> bool {
    of.is_empty() || id == of || id.strip_prefix(of).is_some_and(|r| r.starts_with('/'))
}

enum Parsed {
    Set(Status),
    Clear(String),
}

fn value_ok(v: &str) -> bool {
    v.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
}

fn id_ok(id: &str) -> bool {
    id.len() <= 128
        && id.split('/').count() <= 8
        && id.split('/').all(|s| {
            (1..=32).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        })
}

/// Decode a free-text value: `None` breaks the whole report.
fn text(v: &str, max_encoded: usize, max_decoded: usize) -> Option<String> {
    if v.len() > max_encoded {
        return None;
    }
    let bytes = crate::base64::decode(v)?;
    let s = String::from_utf8(bytes).ok()?;
    (s.len() <= max_decoded && !s.chars().any(char::is_control)).then_some(s)
}

fn parse(body: &[u8]) -> Option<Parsed> {
    if body.len() > MAX_BODY {
        return None;
    }
    let body = std::str::from_utf8(body).ok()?;
    let mut keys: Vec<(&str, &str)> = Vec::new();
    for pair in body.split(':') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k.len() > 16 {
            return None;
        }
        if k.is_empty() || !k.bytes().all(|b| b.is_ascii_lowercase()) || !value_ok(v) {
            continue;
        }
        keys.retain(|(old, _)| *old != k);
        keys.push((k, v));
    }
    let get = |k: &str| keys.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
    let id = get("id").unwrap_or("");
    if !id.is_empty() && !id_ok(id) {
        return None;
    }
    let progress = get("progress")
        .and_then(|p| p.parse::<u8>().ok())
        .filter(|p| *p <= 100);
    let state = match get("state")? {
        "idle" => State::Idle,
        "working" => State::Working { progress },
        "blocked" => State::Blocked {
            need: match get("kind") {
                Some("permission") => Some(Need::Permission),
                Some("question") => Some(Need::Question),
                Some("auth") => Some(Need::Auth),
                _ => None,
            },
            progress,
        },
        "done" => State::Done,
        "error" => State::Error,
        "clear" => return Some(Parsed::Clear(id.to_owned())),
        _ => return None,
    };
    let msg = match get("msg") {
        Some(m) => Some(text(m, 2732, 2048)?),
        None => None,
    };
    let title = match get("title") {
        Some(t) => Some(text(t, 256, 192)?),
        None => None,
    };
    let app = get("app")
        .filter(|a| {
            (1..=32).contains(&a.len())
                && a.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        })
        .map(str::to_owned);
    Some(Parsed::Set(Status {
        id: id.to_owned(),
        state,
        app,
        title,
        msg,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(r: &mut Records, body: &str) -> Report {
        r.report(body.as_bytes())
    }

    #[test]
    fn spec_examples_and_lifetimes() {
        let mut r = Records::default();
        assert_eq!(feed(&mut r, "?"), Report::Query);
        // "Installing updates", then blocked on a password.
        feed(
            &mut r,
            "state=working:app=brew:msg=SW5zdGFsbGluZyB1cGRhdGVz",
        );
        feed(
            &mut r,
            "state=blocked:kind=auth:app=brew:msg=UGFzc3dvcmQgcmVxdWlyZWQgdG8gaW5zdGFsbCB1cGRhdGVz",
        );
        let all = r.all(true);
        assert_eq!(all.len(), 1, "a report replaces its record");
        assert_eq!(
            all[0].state,
            State::Blocked {
                need: Some(Need::Auth),
                progress: None
            }
        );
        assert_eq!(
            all[0].msg.as_deref(),
            Some("Password required to install updates")
        );
        // Children inherit `app`; the blocked child outranks the root.
        feed(
            &mut r,
            "state=working:app=deploy:msg=RGVwbG95aW5nIHYyLjQuMQ==",
        );
        feed(&mut r, "state=working:id=us-east:progress=40");
        feed(&mut r, "state=blocked:kind=permission:id=eu-west");
        let all = r.all(true);
        assert_eq!(all.len(), 3);
        assert!(all.iter().all(|s| s.app.as_deref() == Some("deploy")));
        assert_eq!(most_urgent(&all).unwrap().id, "eu-west");
        // Gone with the process; done survives it and the prompt.
        feed(&mut r, "state=done:id=us-east:msg=SGVhbHRoeQ");
        assert_eq!(r.all(false).len(), 1);
        r.settle();
        assert_eq!(r.all(true)[0].state, State::Done);
        r.seen();
        assert!(r.all(true).is_empty());
        // `clear` with no id removes everything.
        feed(&mut r, "state=error:id=a/b");
        feed(&mut r, "state=idle");
        feed(&mut r, "state=clear");
        assert!(r.all(true).is_empty());
    }

    #[test]
    fn bad_reports_change_nothing() {
        let mut r = Records::default();
        feed(&mut r, "state=working:id=keep");
        for body in [
            "state=later",                          // unknown state
            "msg=SGk",                              // no state
            "state=idle:id=a//b",                   // empty segment
            "state=idle:id=a/b/c/d/e/f/g/h/i",      // 9 levels
            "state=idle:msg=AA",                    // decodes to a NUL
            "state=idle:msg=@@@@",                  // not base64 (skipped pair: fine)
            "state=idle:keyfarlongerthansixteen=1", // key over the limit
        ] {
            feed(&mut r, body);
        }
        let ids: Vec<String> = r.all(true).into_iter().map(|s| s.id).collect();
        // Only the report with a merely malformed pair applies (root, idle).
        assert_eq!(ids, ["keep", ""]);
        // Clearing a parent clears its children, not lookalikes.
        feed(&mut r, "state=idle:id=keep/x");
        feed(&mut r, "state=idle:id=keeper");
        feed(&mut r, "state=clear:id=keep");
        let ids: Vec<String> = r.all(true).into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["", "keeper"]);
    }
}
