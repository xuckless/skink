//! Program Resume Protocol (OSC 7577, revision 0.6), both sides. Spec:
//! <https://www.superlogical.com/rex/docs/build/program-resume>.
//!
//! - **Outer**: a terminal that supports it (Rex, or another Skink) sets
//!   `OSC7577_TOKEN`; Skink tells it how to come back (`skink` in the project
//!   for a session, else `skink` with the open files) and clears that when
//!   the user quits. Children never inherit the outer token
//!   (`skink_core::RESUME_TOKEN_VAR`).
//! - **Host**: each terminal tab gets a token of its own; programs in it
//!   (an editor, an AI agent) report how to resume, and the session brings
//!   them back. Reports are checked as the spec says: the `mac` over the
//!   body and token, the clock, strict keys, and (on Linux) that the owner
//!   runs in that terminal.

use crate::App;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use skink_term::base64;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Reports more than this far from our clock are ignored (spec: 60 s).
const WINDOW_SECS: u64 = 60;
/// The spec's floors: 2048 bytes for the whole sequence, 64 arguments.
const MAX_SEQUENCE: usize = 2048;
const MAX_ARGS: usize = 64;
/// Keys this side implements (for `need`).
const KNOWN: &[&str] = &["pid", "time", "argv", "cwd", "clear", "need", "mac"];

/// A command that brings a program back, and where to run it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

/// Skink's own report to the terminal it runs in.
#[derive(Debug, Default)]
pub enum Outer {
    /// No token: the terminal does not resume programs, or this run should
    /// not be resumed (lean mode, `skink ssh`'s remote side, tests).
    #[default]
    Unsupported,
    Ready {
        token: String,
        /// Skink's own binary, as an absolute path.
        exe: String,
        sent: Sent,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    Nothing,
    Command(Command),
}

/// What a terminal tab holds for the program running in it.
#[derive(Debug)]
pub struct Host {
    token: String,
    /// The newest accepted report's time per owner (replays inside the
    /// window are ignored).
    times: Vec<(u32, u64)>,
    pub held: Held,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    Nothing,
    Command { pid: u32, command: Command },
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn hex_sha256(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn no_control(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

/// A bare command name (looked up on PATH) or an absolute path.
fn program_ok(p: &str) -> bool {
    let bare = !p.contains(['/', '\\'])
        && !p.starts_with('-')
        && !p.as_bytes().get(1).is_some_and(|b| *b == b':');
    !p.is_empty() && (bare || Path::new(p).is_absolute())
}

/// The body for `command` (`None`: clear), ending with its `mac`.
pub fn body(pid: u32, time: u64, command: Option<&Command>, token: &str) -> String {
    let mut b = format!("pid={pid}:time={time}");
    match command {
        Some(c) => {
            let args: Vec<String> = c
                .argv
                .iter()
                .map(|a| base64::encode(a.as_bytes()))
                .collect();
            b.push_str(&format!(":argv={}", args.join(",")));
            if let Some(cwd) = &c.cwd {
                let cwd = base64::encode(cwd.to_string_lossy().as_bytes());
                b.push_str(&format!(":cwd={cwd}"));
            }
        }
        None => b.push_str(":clear=1"),
    }
    let mac = hex_sha256(&[&b, ":", token]);
    format!("{b}:mac={mac}")
}

fn sequence(body: &str) -> String {
    format!("\x1b]7577;{body}\x1b\\")
}

/// Whether `command` can be reported at all: arguments without control
/// characters, a usable program, and within the spec's floors.
fn reportable(c: &Command) -> bool {
    c.argv.len() <= MAX_ARGS
        && c.argv.first().is_some_and(|p| program_ok(p))
        && c.argv.iter().all(|a| no_control(a))
        && c.cwd
            .as_ref()
            .is_none_or(|d| d.is_absolute() && no_control(&d.to_string_lossy()))
        && sequence(&body(u32::MAX, u64::MAX / 10, Some(c), "")).len() <= MAX_SEQUENCE
}

/// Why a verified report is refused: the owner's record goes too.
struct Rejected(u32);

enum Verdict {
    /// Failed the `mac` or the clock: as if never sent.
    Ignored,
    Rejected(Rejected),
    Set {
        pid: u32,
        time: u64,
        command: Command,
    },
    Clear {
        pid: u32,
        time: u64,
    },
}

impl Host {
    pub fn new() -> Self {
        Host {
            token: crate::handoff::new_token(),
            times: Vec::new(),
            held: Held::Nothing,
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// Check and apply one report; `owns(pid)` says whether the process runs
    /// in this terminal.
    pub fn receive(&mut self, raw: &[u8], at: u64, owns: impl Fn(u32) -> bool) {
        match self.verdict(raw, at, owns) {
            Verdict::Ignored => {}
            Verdict::Rejected(Rejected(pid)) => self.drop_owner(pid),
            Verdict::Clear { pid, time } => {
                self.stamp(pid, time);
                self.drop_owner(pid);
            }
            Verdict::Set { pid, time, command } => {
                self.stamp(pid, time);
                self.held = Held::Command { pid, command };
            }
        }
    }

    fn stamp(&mut self, pid: u32, time: u64) {
        self.times.retain(|(p, _)| *p != pid);
        self.times.push((pid, time));
    }

    fn drop_owner(&mut self, pid: u32) {
        if matches!(&self.held, Held::Command { pid: p, .. } if *p == pid) {
            self.held = Held::Nothing;
        }
    }

    fn verdict(&self, raw: &[u8], at: u64, owns: impl Fn(u32) -> bool) -> Verdict {
        let Ok(raw) = std::str::from_utf8(raw) else {
            return Verdict::Ignored;
        };
        let Some((rest, mac)) = raw.rsplit_once(":mac=") else {
            return Verdict::Ignored;
        };
        let hex = mac.len() == 64
            && mac
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex || hex_sha256(&[rest, ":", &self.token]) != mac {
            return Verdict::Ignored;
        }
        let num = |v: &str| {
            (!v.starts_with('0') && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .then(|| v.parse::<u64>().ok())
                .flatten()
        };
        let pairs: Vec<(&str, &str)> = rest.split(':').filter_map(|p| p.split_once('=')).collect();
        let time = pairs
            .iter()
            .find(|(k, _)| *k == "time")
            .and_then(|(_, v)| num(v));
        let pid = pairs
            .iter()
            .find(|(k, _)| *k == "pid")
            .and_then(|(_, v)| num(v))
            .and_then(|p| u32::try_from(p).ok());
        let Some(time) = time.filter(|t| t.abs_diff(at) <= WINDOW_SECS) else {
            return Verdict::Ignored;
        };
        // No usable pid: no owner, nothing to remove.
        let Some(pid) = pid else {
            return Verdict::Ignored;
        };
        if self.times.iter().any(|(p, t)| *p == pid && time < *t) {
            return Verdict::Ignored;
        }
        let reject = Verdict::Rejected(Rejected(pid));
        let well_formed = rest.split(':').all(|p| {
            p.split_once('=').is_some_and(|(k, v)| {
                !k.is_empty()
                    && k.bytes().all(|b| b.is_ascii_lowercase())
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
            })
        });
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| *k).collect();
        let repeats = keys.iter().enumerate().any(|(i, k)| keys[..i].contains(k));
        if !well_formed || repeats || !owns(pid) {
            return reject;
        }
        let get = |k: &str| pairs.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
        let needs_ok = get("need").is_none_or(|n| n.split(',').all(|k| KNOWN.contains(&k)));
        let text = |v: &str| {
            base64::decode(v)
                .and_then(|b| String::from_utf8(b).ok())
                .filter(|s| no_control(s))
        };
        match (get("argv"), get("clear"), needs_ok) {
            (None, Some("1"), true) => Verdict::Clear { pid, time },
            (Some(argv), None, true) => {
                let args: Option<Vec<String>> = argv.split(',').map(text).collect();
                let cwd = match get("cwd") {
                    None => Ok(None),
                    Some(c) => text(c)
                        .map(PathBuf::from)
                        .filter(|p| p.is_absolute())
                        .map(Some)
                        .ok_or(()),
                };
                match (args, cwd) {
                    (Some(argv), Ok(cwd))
                        if argv.len() <= MAX_ARGS
                            && argv.first().is_some_and(|p| program_ok(p)) =>
                    {
                        Verdict::Set {
                            pid,
                            time,
                            command: Command { argv, cwd },
                        }
                    }
                    _ => reject,
                }
            }
            _ => reject,
        }
    }

    /// The command to save, while its owner still runs (or Skink cannot
    /// tell).
    pub fn saved(&self) -> Option<&Command> {
        match &self.held {
            Held::Command { pid, command } if alive(*pid) => Some(command),
            _ => None,
        }
    }
}

#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(target_os = "linux"))]
fn alive(_: u32) -> bool {
    true
}

/// Whether `pid` is `root` or runs beneath it (Linux; elsewhere it cannot
/// be told and is trusted, as the spec allows).
#[cfg(target_os = "linux")]
pub fn descends(pid: u32, root: Option<u32>) -> bool {
    let Some(root) = root else { return false };
    let mut at = pid;
    for _ in 0..64 {
        if at == root {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{at}/stat")) else {
            return false;
        };
        // `pid (comm) state ppid ...`; comm may hold spaces and parens.
        let ppid = stat
            .rsplit_once(')')
            .and_then(|(_, r)| r.split_whitespace().nth(1))
            .and_then(|p| p.parse().ok());
        match ppid {
            Some(p) if p != 0 && p != at => at = p,
            _ => return false,
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub fn descends(_: u32, _: Option<u32>) -> bool {
    true
}

impl App {
    /// The outer terminal's token (`OSC7577_TOKEN`), for a run that should
    /// be brought back: the full editor in a terminal of its own.
    pub fn set_resume_token(&mut self, token: Option<String>) {
        let usable = token.filter(|t| {
            (22..=64).contains(&t.len())
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        // Linux names a replaced binary "skink (deleted)"; the new one is at
        // the same place.
        let exe = std::env::current_exe().ok().map(|e| {
            e.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned()
        });
        self.resume = match (usable, exe) {
            (Some(token), Some(exe)) => Outer::Ready {
                token,
                exe,
                sent: Sent::Nothing,
            },
            _ => Outer::Unsupported,
        };
    }

    /// How to bring this run back: `skink` in the project (its session
    /// reopens everything), else `skink` with the folder and open files.
    fn resume_command(&self, exe: &str) -> Option<Command> {
        let exe = exe.to_owned();
        let session = match &self.session {
            crate::session::SessionState::Project { root } if self.settings.restore_session => {
                Some(root.clone())
            }
            _ => None,
        };
        let command = |argv: Vec<String>, cwd: PathBuf| Command {
            argv,
            cwd: Some(cwd),
        };
        if let Some(root) = session {
            return Some(command(vec![exe], root));
        }
        let cwd = std::env::current_dir().ok()?;
        let mut argv = vec![exe];
        argv.extend(
            self.sidebar
                .as_ref()
                .map(|s| s.tree.root.to_string_lossy().into_owned()),
        );
        let mut c = command(argv, cwd);
        for p in (0..self.tabs.len()).filter_map(|i| self.doc_at(i)?.canon.clone()) {
            c.argv.push(p.to_string_lossy().into_owned());
            if !reportable(&c) {
                c.argv.pop();
                break;
            }
        }
        Some(c)
    }

    /// Tell the outer terminal how to resume Skink when that changed.
    pub(crate) fn report_resume(&mut self) {
        let Outer::Ready { exe, .. } = &self.resume else {
            return;
        };
        let next = match self.resume_command(exe).filter(reportable) {
            Some(c) => Sent::Command(c),
            None => Sent::Nothing,
        };
        self.send_resume(next);
    }

    /// The user quit: nothing to bring back. (Not on SIGHUP or SIGTERM:
    /// that is when the terminal ends and the record is needed.)
    pub(crate) fn clear_resume(&mut self) {
        self.send_resume(Sent::Nothing);
    }

    fn send_resume(&mut self, next: Sent) {
        let Outer::Ready { token, sent, .. } = &mut self.resume else {
            return;
        };
        if *sent == next {
            return;
        }
        let command = match &next {
            Sent::Command(c) => Some(c),
            Sent::Nothing => None,
        };
        let b = body(std::process::id(), now(), command, token);
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "{}", sequence(&b));
        let _ = out.flush();
        *sent = next;
    }

    /// Check what the programs in terminal tabs reported.
    pub(crate) fn poll_resume_reports(&mut self) {
        let at = now();
        for tab in &mut self.tabs {
            let crate::Tab::Term(p) = tab else { continue };
            let root = p.term.process_id();
            for raw in p.term.take_resume_reports() {
                p.resume.receive(&raw, at, |pid| descends(pid, root));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "dummy-token-replace-me";

    #[test]
    fn spec_example_macs() {
        let nvim = Command {
            argv: vec![
                "nvim".into(),
                "-S".into(),
                "/home/user/.local/state/nvim/sessions/8f2c1d.vim".into(),
            ],
            cwd: None,
        };
        let b = body(74877, 1795543200, Some(&nvim), TOKEN);
        assert!(
            b.ends_with(":mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b"),
            "{b}"
        );
        let b = body(74877, 1795543200, None, TOKEN);
        assert!(
            b.ends_with(":mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93"),
            "{b}"
        );
        let lazygit = Command {
            argv: vec!["lazygit".into()],
            cwd: Some("/home/user/src/project".into()),
        };
        let b = body(74877, 1795543200, Some(&lazygit), TOKEN);
        assert!(
            b.ends_with(":mac=35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1"),
            "{b}"
        );
    }

    fn host() -> Host {
        Host {
            token: TOKEN.into(),
            times: Vec::new(),
            held: Held::Nothing,
        }
    }

    /// A report signed with the right token.
    fn signed(pid: u32, time: u64, extra: &str) -> Vec<u8> {
        let rest = format!("pid={pid}:time={time}{extra}");
        let mac = hex_sha256(&[&rest, ":", TOKEN]);
        format!("{rest}:mac={mac}").into_bytes()
    }

    #[test]
    fn host_checks_reports_as_the_spec_says() {
        let t = 1795543200;
        let nvim = ":argv=bnZpbQ==";
        let mut h = host();
        let held = |h: &Host| match &h.held {
            Held::Command { command, .. } => Some(command.argv.clone()),
            Held::Nothing => None,
        };
        // Accepted, then ignored: a wrong mac, an old time, a replay from
        // before the last accepted one, a pid outside the terminal.
        h.receive(&signed(7, t, nvim), t, |_| true);
        assert_eq!(held(&h), Some(vec!["nvim".to_owned()]));
        let mut forged = signed(7, t, ":argv=c2g=");
        let n = forged.len();
        forged[n - 1] = if forged[n - 1] == b'0' { b'1' } else { b'0' };
        h.receive(&forged, t, |_| true);
        h.receive(&signed(7, t - 100, ":argv=c2g="), t, |_| true);
        h.receive(&signed(7, t - 1, ":argv=c2g="), t, |_| true);
        assert_eq!(held(&h), Some(vec!["nvim".to_owned()]));
        // Rejected (verified but wrong): the owner's record goes.
        for bad in [
            ":argv=Li9ydW4uc2g=",              // ./run.sh: relative
            ":argv=bnZpbQ==:clear=1",          // both
            ":argv=bnZpbQ==:cwd=cHJvamVjdA==", // relative cwd
            ":argv=bnZpbQ==:need=later",       // a key we lack
            ":argv=bnZpbQ==:argv=bnZpbQ==",    // repeated
            ":argv=AA==",                      // control character
        ] {
            h.receive(&signed(7, t, nvim), t, |_| true);
            h.receive(&signed(7, t, bad), t, |_| true);
            assert_eq!(held(&h), None, "{bad}");
        }
        // Another owner's rejection keeps this one; a pid outside the
        // terminal is refused; clear removes it.
        h.receive(&signed(7, t, nvim), t, |_| true);
        h.receive(&signed(8, t, ":argv=Li9ydW4uc2g="), t, |_| true);
        h.receive(&signed(9, t, ":argv=c2g="), t, |p| p != 9);
        assert_eq!(held(&h), Some(vec!["nvim".to_owned()]));
        h.receive(&signed(7, t, ":clear=1"), t, |_| true);
        assert_eq!(held(&h), None);
        // Unknown keys are ignored; empty later arguments are kept.
        h.receive(&signed(7, t, ":argv=c3No,,ZGV2Ym94:later=x"), t, |_| true);
        assert_eq!(
            held(&h),
            Some(vec!["ssh".into(), "".into(), "devbox".into()])
        );
    }

    #[test]
    fn commands_that_cannot_be_reported() {
        let c = |argv: &[&str]| Command {
            argv: argv.iter().map(|s| (*s).to_owned()).collect(),
            cwd: None,
        };
        assert!(reportable(&c(&["skink", "/a b/é.rs"])));
        assert!(!reportable(&c(&["./skink"])));
        assert!(!reportable(&c(&["-x"])));
        assert!(!reportable(&c(&["skink", "a\nb"])));
        assert!(!reportable(&c(&["skink", &"x".repeat(2000)])));
        assert!(!reportable(&c(&[])));
    }
}
