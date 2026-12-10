//! `skink code --serve`: one set of language servers per project, shared by
//! every `skink code` / `skink mcp` run outside Skink. Ten agents asking
//! about one Rust project then share one rust-analyzer (one index, one
//! RAM bill) instead of starting and indexing ten.
//!
//! The first run starts the server (detached, in the project root) and
//! later runs find it through an announce file in a per-user folder,
//! keyed by project root and Skink version: `{endpoint, token, pid}`. The
//! wire is the hand-off's (JSON lines, token checked, loopback only).
//! Files are open in the servers only while a run uses them, with the text
//! on disk then, so the servers read everything else from disk as any
//! editor's would (see `skink_tools::Shared`). The server stops after
//! [`IDLE`] without calls, or on `skink code --stop`.
//! `SKINK_CODE_SERVER=off` runs every call in its own process again.

use crate::handoff::{self, Endpoint, Incoming, Reply, ToolAnswer, ToolCall};
use serde::{Deserialize, Serialize};
use skink_tools::{Needs, Op, Shared, Warmth, Workspace};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// A server with no calls for this long stops (and its servers with it).
const IDLE: Duration = Duration::from_secs(20 * 60);
/// A lock younger than this, with no server announced: one is starting.
const STARTING: Duration = Duration::from_secs(30);
/// How often a server checks it is still the announced one.
const RECHECK: Duration = Duration::from_secs(30);
/// How long a run waits for a server it started.
const START_WAIT: Duration = Duration::from_secs(15);
/// The call that stops a server (no tool has this name).
const STOP: &str = "--stop";

/// What the announce file holds.
#[derive(Serialize, Deserialize)]
struct Announce {
    endpoint: String,
    token: String,
    pid: u32,
}

/// Where a project's server is announced, and its lock and log.
pub(crate) struct Spot {
    dir: PathBuf,
    name: String,
}

/// This binary's file (size, modified): a rebuild or upgrade with the same
/// version number is another server.
fn build() -> Option<(u64, std::time::SystemTime)> {
    let m = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Spot {
    /// In the per-user runtime folder (`$XDG_RUNTIME_DIR/skink`, else the
    /// state folder's `run`), private to the user.
    pub(crate) fn of(root: &Path) -> Option<Spot> {
        let dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|d| d.is_dir())
            .map(|d| d.join("skink"))
            .or_else(|| skink_config::state_dir().map(|d| d.join("run")))?;
        Some(Spot::in_dir(dir, root))
    }

    fn in_dir(dir: PathBuf, root: &Path) -> Spot {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::fs::canonicalize(root)
            .unwrap_or_else(|_| root.to_path_buf())
            .hash(&mut h);
        env!("CARGO_PKG_VERSION").hash(&mut h);
        build().hash(&mut h);
        Spot {
            dir,
            name: format!("code-{:016x}", h.finish()),
        }
    }

    fn file(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("{}.{ext}", self.name))
    }

    /// The announced server, if any (it may have died since).
    fn read(&self) -> Option<(Endpoint, String)> {
        let a: Announce = serde_json::from_slice(&std::fs::read(self.file("json")).ok()?).ok()?;
        Some((Endpoint::parse(&a.endpoint)?, a.token))
    }

    /// Another server is starting (it holds a young lock).
    fn starting(&self) -> bool {
        std::fs::metadata(self.file("lock"))
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() < STARTING)
    }

    fn make_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// Become the project's server: the lock is ours, or it was left by
    /// one that died (it announced a server that does not answer, or it
    /// never announced one and is old).
    fn lock(&self) -> bool {
        let take = || {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.file("lock"))
                .is_ok()
        };
        if take() {
            return true;
        }
        let held = match self.read() {
            Some((e, _)) => answers(&e),
            None => self.starting(),
        };
        if held {
            return false;
        }
        let _ = std::fs::remove_file(self.file("lock"));
        take()
    }

    /// Is this server still the announced one? (Two that started in a
    /// race: the one announced last serves, the other leaves.)
    fn announced(&self, token: &str) -> bool {
        self.read().is_some_and(|(_, t)| t == token)
    }

    fn announce(&self, s: &handoff::Server) -> std::io::Result<()> {
        let a = Announce {
            endpoint: s.endpoint.to_env(),
            token: s.token.clone(),
            pid: std::process::id(),
        };
        let tmp = self.file("json.tmp");
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        std::io::Write::write_all(&mut o.open(&tmp)?, &serde_json::to_vec(&a)?)?;
        std::fs::rename(tmp, self.file("json"))
    }

    /// Take the announcement down, if it is still this server's.
    fn withdraw(&self, token: &str) {
        if self.read().is_some_and(|(_, t)| t == token) {
            let _ = std::fs::remove_file(self.file("json"));
        }
        let _ = std::fs::remove_file(self.file("lock"));
    }
}

fn ask(endpoint: &Endpoint, token: &str, tool: &str) -> Result<Reply, handoff::AskError> {
    let call = ToolCall {
        token: token.into(),
        tool: tool.into(),
        args: serde_json::json!({}),
        cwd: PathBuf::new(),
    };
    handoff::ask(endpoint, &call)
}

/// Does a server listen there? (No token: refused before anything runs.)
fn answers(endpoint: &Endpoint) -> bool {
    matches!(ask(endpoint, "", ""), Ok(Reply::Refused(_)))
}

/// Is the shared server wanted (`SKINK_CODE_SERVER=off` says no)?
pub(crate) fn wanted() -> bool {
    !std::env::var("SKINK_CODE_SERVER").is_ok_and(|v| matches!(v.as_str(), "off" | "0" | "false"))
}

/// Which server a run wants.
pub(crate) enum Find {
    /// The announced one, else a new one.
    Running,
    /// Another one: the server with this token did not answer.
    Restart { dead: String },
}

/// The project's server, started when there is none. `None` when it
/// cannot be had: the run then starts its own language servers.
pub(crate) fn connect(root: &Path, find: Find) -> Option<(Endpoint, String)> {
    let spot = Spot::of(root)?;
    let dead = match find {
        Find::Running => match spot.read() {
            Some(found) => return Some(found),
            // None announced: start one unless one is starting.
            None if spot.starting() => String::new(),
            None => {
                start(&spot, root).ok()?;
                String::new()
            }
        },
        // The new server finds the dead one's lock stale.
        Find::Restart { dead } => {
            start(&spot, root).ok()?;
            dead
        }
    };
    let end = Instant::now() + START_WAIT;
    while Instant::now() < end {
        if let Some(found) = spot.read().filter(|(_, t)| *t != dead) {
            return Some(found);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

/// Start a server for `root`, detached from this terminal.
fn start(spot: &Spot, root: &Path) -> std::io::Result<()> {
    spot.make_dir()?;
    let log = std::fs::File::create(spot.file("log"))?;
    let mut c = std::process::Command::new(std::env::current_exe()?);
    c.args(["code", "--serve"])
        .arg(root)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    #[cfg(windows)]
    {
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0208);
    }
    let mut child = c.spawn()?;
    // Reap it when it stops (`skink mcp` lives longer than the server).
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// `skink code --stop`: stop the project's server.
pub(crate) fn stop(root: &Path) -> String {
    let Some((e, t)) = Spot::of(root).and_then(|s| s.read()) else {
        return format!("no code server for {}\n", root.display());
    };
    match ask(&e, &t, STOP) {
        Ok(_) => format!("stopped the code server for {}\n", root.display()),
        Err(_) => format!("the code server for {} was not running\n", root.display()),
    }
}

/// `skink code --serve ROOT`.
pub(crate) fn serve_main(root: &Path) -> u8 {
    let Some(spot) = Spot::of(root) else {
        eprintln!("skink code --serve: no folder to announce the server in");
        return 1;
    };
    let lsp = crate::toolbox::headless_lsp(root);
    match serve(&spot, root, lsp, IDLE) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("skink code --serve: {e}");
            1
        }
    }
}

/// Answer tool calls for `root` until idle for `idle` or stopped.
fn serve(
    spot: &Spot,
    root: &Path,
    lsp: Arc<dyn skink_lsp::LspProvider>,
    idle: Duration,
) -> std::io::Result<()> {
    spot.make_dir()?;
    if !spot.lock() {
        // Another server has the project.
        return Ok(());
    }
    let (wake_tx, wake_rx) = mpsc::channel::<()>();
    let wake: crate::WakeFn = Arc::new(move || {
        let _ = wake_tx.send(());
    });
    let server = handoff::Server::start(&spot.dir, wake.clone())?;
    spot.announce(&server)?;
    let shared = Shared::new();
    let built = build();
    let busy = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(Instant::now()));
    let since = |last: &Mutex<Instant>| last.lock().map_or(Duration::ZERO, |t| t.elapsed());
    'serve: loop {
        while let Some(incoming) = server.try_recv() {
            *last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            let (call, conn) = match incoming {
                Incoming::Tool { call, conn } => (call, conn),
                Incoming::Open { conn, .. } => {
                    conn.reply(Reply::Refused("a code server opens no files".into()));
                    continue;
                }
            };
            if call.tool == STOP {
                conn.reply(Reply::Done);
                break 'serve;
            }
            let op = match skink_tools::tool(&call.tool) {
                None => Err(format!("unknown tool {}", call.tool)),
                Some(t) if t.needs == Needs::Editor => Err(format!(
                    "{} needs a running Skink: use it from one of Skink's terminal tabs",
                    t.name
                )),
                Some(t) => Op::from_json(t.name, &call.args),
            };
            let op = match op {
                Ok(op) => op,
                Err(e) => {
                    conn.reply(Reply::Tool(ToolAnswer::Failed(e)));
                    continue;
                }
            };
            let ws = Workspace::new(
                root.to_path_buf(),
                call.cwd,
                Some(lsp.clone()),
                Warmth::Warm,
            )
            .sharing(&shared);
            let (busy, last, wake) = (busy.clone(), last.clone(), wake.clone());
            busy.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let (a, _) = crate::toolbox::answer(ws.run(&op));
                // Its files close before the caller hears back.
                drop(ws);
                conn.reply(Reply::Tool(a));
                *last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                busy.fetch_sub(1, Ordering::SeqCst);
                wake();
            });
        }
        let quiet = since(&last);
        let unused = busy.load(Ordering::SeqCst) == 0;
        // Replaced by a rebuild or upgrade: callers now look for another.
        let replaced = build() != built;
        if unused && (quiet >= idle || replaced || !spot.announced(&server.token)) {
            break;
        }
        let wait = idle
            .saturating_sub(quiet)
            .clamp(Duration::from_secs(1), RECHECK);
        let _ = wake_rx.recv_timeout(wait);
    }
    spot.withdraw(&server.token);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_share_one_server_that_stops_on_request() {
        let d = std::env::temp_dir().join(format!("skink-codeserver-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let root = d.join("proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "fn one() {}\nfn two() {}\n").unwrap();
        let spot = Spot::in_dir(d.join("run"), &root);
        let lsp: Arc<dyn skink_lsp::LspProvider> =
            skink_host::providers_with(&root, |_| None, &skink_host::ProviderOptions::default())
                .lsp;
        let (s, r) = (Spot::in_dir(d.join("run"), &root), root.clone());
        let server = std::thread::spawn(move || serve(&s, &r, lsp, Duration::from_secs(60)));
        let end = Instant::now() + Duration::from_secs(10);
        let (e, t) = loop {
            if let Some(found) = spot.read() {
                break found;
            }
            assert!(Instant::now() < end, "never announced");
            std::thread::sleep(Duration::from_millis(20));
        };
        // A second server for the project steps aside.
        let lsp2 = skink_host::providers_with(&root, |_| None, &Default::default()).lsp;
        serve(&spot, &root, lsp2, Duration::from_secs(60)).unwrap();
        assert_eq!(spot.read().map(|f| f.1), Some(t.clone()));
        // Several callers at once, each answered.
        let callers: Vec<_> = (0..4)
            .map(|_| {
                let (e, t, cwd) = (e.clone(), t.clone(), root.clone());
                std::thread::spawn(move || {
                    handoff::ask(
                        &e,
                        &ToolCall {
                            token: t,
                            tool: "outline".into(),
                            args: serde_json::json!({"path": "a.rs"}),
                            cwd,
                        },
                    )
                })
            })
            .collect();
        for c in callers {
            match handoff::join_within(c, 20) {
                Ok(Reply::Tool(ToolAnswer::Done { text, .. })) => {
                    assert!(text.contains("fn one") && text.contains("fn two"), "{text}")
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(matches!(ask(&e, "wrong", "outline"), Ok(Reply::Refused(_))));
        assert!(matches!(ask(&e, &t, STOP), Ok(Reply::Done)));
        handoff::join_within(server, 20).unwrap();
        assert!(spot.read().is_none(), "withdrawn");
        assert!(!spot.file("lock").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
