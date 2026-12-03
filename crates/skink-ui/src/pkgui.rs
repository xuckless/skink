//! Packages in the editor: what is installed loads at start (grammars,
//! language servers, themes, tool PATH, scripts), `:install` runs on a
//! worker, `:uninstall` and `:packages enable/disable` apply at once, and a
//! file with no grammar gets one hint per type.

use crate::App;
use crate::nav::{Level, ToastAction};
use crate::packages::{self, Active, Installed, Job, Spec, Store, When};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

#[derive(Default)]
pub(crate) struct Packages {
    pub(crate) active: Active,
    pub(crate) installed: Vec<Installed>,
    pub(crate) work: Vec<Work>,
    /// File types already hinted this session.
    hinted: BTreeSet<String>,
    /// The package index, asked for when the catalog first opens.
    pub(crate) index: Index,
    /// What this project could use that is not installed.
    pub(crate) recommended: Vec<(Spec, String)>,
    /// Scripts and project settings waiting for the trust question, asked
    /// one at a time.
    pub(crate) to_trust: Vec<crate::script::TrustAsk>,
}

#[derive(Default)]
pub(crate) enum Index {
    #[default]
    NotAsked,
    Loading,
    Loaded(Vec<packages::Entry>),
    Failed(String),
}

/// Background package work.
pub(crate) enum Work {
    Install {
        label: String,
        /// The step it is at, for the catalog.
        at: String,
        rx: Receiver<Job>,
    },
    /// `:install .` working out what the project needs.
    Plan {
        rx: Receiver<Plan>,
        then: AfterPlan,
        root: std::path::PathBuf,
    },
    /// The package index, for the catalog.
    Index(Receiver<Result<Vec<packages::Entry>, String>>),
}

type Plan = Result<Vec<(Spec, String)>, String>;

/// What a project's package list is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterPlan {
    /// `:install .`: ask, then install.
    Ask,
    /// A project opened for the first time: offer them in a toast.
    Offer,
    /// The catalog's "for this project".
    Recommend,
}

/// Projects whose packages were offered already, one path per line.
const OFFERED: &str = "offered-packages.txt";

impl App {
    pub(crate) fn pkg_store(&self) -> Option<Store> {
        self.data_dir.clone().map(Store::at)
    }

    /// `package kotlin` for a file inside an installed package, else `None`.
    pub(crate) fn script_owner(&self, path: &Path) -> Option<String> {
        let store = self.pkg_store()?;
        let rel = path.strip_prefix(store.data.join("packages")).ok()?;
        let name = rel
            .components()
            .next()?
            .as_os_str()
            .to_string_lossy()
            .into_owned();
        Some(format!("package {name}"))
    }

    /// Register what the installed packages add. Called once before the
    /// first frame; the grammars themselves load on first use, on a worker.
    pub(crate) fn load_packages(&mut self) {
        self.reload_packages();
        if !self.pkgs.active.broken.is_empty() {
            let msg = format!(
                "Broken packages (:packages): {}",
                self.pkgs.active.broken.join("; ")
            );
            self.toast(Level::Warn, msg);
        }
        self.suggest_package();
    }

    pub(crate) fn reload_packages(&mut self) {
        let Some(store) = self.pkg_store() else {
            return;
        };
        let new = store.active();
        for old in &self.pkgs.active.grammars {
            if !new.grammars.iter().any(|g| g.name == old.name) {
                skink_syntax::unregister_grammar(&old.name);
            }
        }
        for g in &new.grammars {
            // Unchanged grammars keep their compiled module.
            if !self.pkgs.active.grammars.contains(g) {
                skink_syntax::register_grammar(g.clone());
            }
        }
        self.pkgs.active = new;
        self.pkgs.installed = store.installed();
        // Files that had no grammar, or a package one, pick theirs again.
        for i in 0..self.tabs.len() {
            let Some(path) = self
                .doc_at(i)
                .filter(|d| {
                    d.syntax
                        .as_ref()
                        .is_none_or(|s| matches!(s.hl.lang(), skink_syntax::Lang::Dyn(_)))
                })
                .and_then(|d| d.editor.buffer.path().map(Path::to_path_buf))
            else {
                continue;
            };
            let on = self.settings_for(Some(&path)).syntax;
            if let Some(d) = self.doc_at_mut(i) {
                d.reset_syntax(on);
            }
        }
        self.refresh_packages_view();
        self.refresh_catalog();
    }

    /// "No grammar for X: :install Y", once per file type.
    pub(crate) fn suggest_package(&mut self) {
        let Some(path) = self.doc.editor.buffer.path().map(Path::to_path_buf) else {
            return;
        };
        if skink_syntax::language_for_path(&path).is_some() {
            return;
        }
        let Some(name) = packages::suggestion_for(&path, &self.pkgs.installed) else {
            return;
        };
        let kind = match path.extension() {
            Some(x) => format!(".{}", x.to_string_lossy()),
            None => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        if self.pkgs.hinted.insert(kind.clone()) {
            self.toast_offer(
                format!("No grammar for {kind}"),
                ToastAction::Install(vec![Spec::Name(name.to_owned())]),
            );
        }
    }

    /// A package is being installed.
    pub(crate) fn installing(&self) -> bool {
        self.pkgs
            .work
            .iter()
            .any(|w| matches!(w, Work::Install { .. }))
    }

    /// The first time a project opens: offer the packages it needs. Looks
    /// at file names only, on a worker, against the built-in package list.
    pub(crate) fn offer_project_kits(&mut self) {
        let root = self.project_root();
        let Some(state) = &self.state_dir else { return };
        let offered = std::fs::read_to_string(state.join(OFFERED)).unwrap_or_default();
        if self.lean_process()
            || crate::project_root_of(&root).is_none()
            || offered.lines().any(|l| Path::new(l) == root)
        {
            return;
        }
        self.plan_packages(root, AfterPlan::Offer);
    }

    /// Work out on a worker what the project in `root` needs.
    pub(crate) fn plan_packages(&mut self, root: std::path::PathBuf, then: AfterPlan) {
        let (tx, rx) = channel();
        let wake = self.wake.clone();
        let store = self.pkg_store();
        let scan = root.clone();
        std::thread::spawn(move || {
            let plan = store
                .ok_or_else(|| "no data folder (set SKINK_DATA_DIR)".to_owned())
                .and_then(|s| s.project_plan(&scan, then == AfterPlan::Ask));
            let _ = tx.send(plan);
            if let Some(w) = wake {
                w();
            }
        });
        self.pkgs.work.push(Work::Plan { rx, then, root });
    }

    fn offer_kits(&mut self, plan: Vec<(Spec, String)>, root: &Path) {
        let names: Vec<String> = plan.iter().map(|(s, _)| s.to_string()).collect();
        let shown = match names.as_slice() {
            [a, b, c, rest @ ..] if !rest.is_empty() => {
                format!("{a}, {b}, {c} and {} more", rest.len())
            }
            all => all.join(", "),
        };
        self.toast_offer(
            format!("Packages for this project: {shown}"),
            ToastAction::Install(plan.into_iter().map(|(s, _)| s).collect()),
        );
        // Offered once; `:packages` lists them any time.
        if let Some(state) = &self.state_dir {
            use std::io::Write;
            let _ = std::fs::create_dir_all(state);
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(state.join(OFFERED));
            if let Ok(mut f) = file {
                let _ = writeln!(f, "{}", root.display());
            }
        }
    }

    /// `:install NAME | owner/repo[/package][@tag] | DIR | .`
    pub(crate) fn install_cmd(&mut self, arg: &str) {
        let arg = arg.trim();
        if arg.is_empty() {
            self.doc.editor.message =
                Some("usage: :install NAME | owner/repo[/package][@tag] | DIR | .".into());
            return;
        }
        if arg == "." {
            self.plan_packages(self.project_root(), AfterPlan::Ask);
            self.toast(Level::Info, "Looking at the project's files...");
            return;
        }
        match Spec::parse(arg) {
            Ok(spec) => self.start_install(vec![spec]),
            Err(e) => self.doc.editor.message = Some(e),
        }
    }

    pub(crate) fn start_install(&mut self, specs: Vec<Spec>) {
        for spec in specs {
            let label = spec.to_string();
            let (tx, rx) = channel();
            let wake = self.wake.clone();
            let store = self.pkg_store();
            std::thread::spawn(move || {
                let Some(store) = store else {
                    let _ = tx.send(Job::Failed {
                        step: packages::Step::Resolving,
                        reason: "no data folder (set SKINK_DATA_DIR)".into(),
                    });
                    return;
                };
                store.install(&spec, When::Always, &mut |j| {
                    let _ = tx.send(j.clone());
                    if let Some(w) = &wake {
                        w();
                    }
                });
            });
            self.toast(Level::Info, format!("Installing {label}..."));
            self.pkgs.work.push(Work::Install {
                label,
                at: "waiting".into(),
                rx,
            });
        }
    }

    pub(crate) fn poll_packages(&mut self) {
        if self.pkgs.work.is_empty() {
            return;
        }
        let mut done = Vec::new();
        let mut plans = Vec::new();
        let mut index = None;
        self.pkgs.work.retain_mut(|w| match w {
            Work::Install { label, at, rx } => {
                let mut finished = false;
                while let Ok(j) = rx.try_recv() {
                    if matches!(j, Job::Done(_) | Job::Failed { .. }) {
                        done.push((label.clone(), j));
                        finished = true;
                    } else {
                        *at = j.to_string();
                    }
                }
                !finished
            }
            Work::Plan { rx, then, root } => match rx.try_recv() {
                Ok(p) => {
                    plans.push((p, *then, root.clone()));
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            },
            Work::Index(rx) => match rx.try_recv() {
                Ok(i) => {
                    index = Some(i);
                    false
                }
                Err(TryRecvError::Empty) => true,
                Err(TryRecvError::Disconnected) => false,
            },
        });
        let mut changed = false;
        for (label, job) in done {
            match &job {
                Job::Done(d) => {
                    changed = true;
                    // Its hint and "Installing..." are answered now.
                    let hint = ToastAction::Install(vec![Spec::Name(d.name.clone())]);
                    let busy = format!("Installing {label}");
                    self.toasts
                        .retain(|t| t.action != hint && !t.text.starts_with(&busy));
                    let mut msg = job.to_string();
                    // "Adds ..." says what changed; the other notes are
                    // things to do. Never only a cut-off toast: each to-do is
                    // its own toast, and all are kept in :messages.
                    let (adds, todo): (Vec<_>, Vec<_>) =
                        d.notes.iter().partition(|n| n.starts_with("Adds "));
                    for a in adds {
                        msg.push_str(": ");
                        msg.push_str(&a["Adds ".len()..]);
                    }
                    if !todo.is_empty() {
                        msg.push_str(" · next steps in :messages");
                    }
                    self.toast(Level::Info, msg);
                    for n in todo {
                        self.toast(Level::Warn, n.clone());
                    }
                }
                _ => self.toast(Level::Error, format!("{label}: {job}")),
            }
        }
        if changed {
            self.reload_packages();
        }
        if let Some(i) = index {
            self.pkgs.index = match i {
                Ok(v) => Index::Loaded(v),
                Err(e) => Index::Failed(e),
            };
        }
        for (plan, then, root) in plans {
            match (then, plan) {
                (AfterPlan::Recommend, p) => self.pkgs.recommended = p.unwrap_or_default(),
                (AfterPlan::Offer, Ok(p)) if !p.is_empty() => self.offer_kits(p, &root),
                (AfterPlan::Offer, _) => {}
                (AfterPlan::Ask, Ok(p)) if p.is_empty() => self.toast(
                    Level::Info,
                    "This project needs no packages that are not installed",
                ),
                (AfterPlan::Ask, Ok(p)) => self.open_choice(crate::prompt::Choice::InstallPlan(p)),
                (AfterPlan::Ask, Err(e)) => self.toast(Level::Error, e),
            }
        }
        self.refresh_catalog();
    }

    /// `:uninstall NAME`
    pub(crate) fn uninstall_cmd(&mut self, name: &str) {
        let name = name.trim();
        let Some(store) = self.pkg_store() else {
            return;
        };
        match store.uninstall(name) {
            Ok(()) => {
                self.reload_packages();
                self.toast(Level::Info, format!("Uninstalled {name}"));
            }
            Err(e) => self.doc.editor.message = Some(e),
        }
    }

    /// `:packages [list | enable NAME | disable NAME]`
    pub(crate) fn packages_cmd(&mut self, args: &[&str]) {
        let toggle = match args {
            ["enable", n] => Some((*n, true)),
            ["disable", n] => Some((*n, false)),
            [] => return self.open_catalog(),
            ["list"] => None,
            _ => {
                self.doc.editor.message =
                    Some("usage: :packages [list | enable NAME | disable NAME]".into());
                return;
            }
        };
        if let Some((name, on)) = toggle {
            let r = self
                .pkg_store()
                .ok_or_else(|| "no data folder".to_owned())
                .and_then(|s| s.set_enabled(name, on));
            match r {
                Ok(()) => {
                    self.reload_packages();
                    let verb = if on { "Enabled" } else { "Disabled" };
                    self.toast(Level::Info, format!("{verb} {name}"));
                }
                Err(e) => self.doc.editor.message = Some(e),
            }
            return;
        }
        let text = self.packages_text();
        self.open_view("Packages", &text);
    }

    fn packages_text(&self) -> String {
        let mut text = String::from("Installed packages\n\n");
        if self.pkgs.installed.is_empty() {
            text.push_str(
                "  None yet. :install NAME, or :install . for what this project needs.\n",
            );
        }
        for p in &self.pkgs.installed {
            let state = match &p.state {
                packages::PkgState::Installed => "on".to_owned(),
                packages::PkgState::Disabled => "off".to_owned(),
                packages::PkgState::Broken(why) => format!("broken: {why}"),
            };
            text.push_str(&format!(
                "  {:<14} {:<9} {:<4} {}\n",
                p.name, p.version, state, p.source
            ));
        }
        text.push_str(
            "\n:packages disable NAME / enable NAME, :uninstall NAME, :install NAME.\n\
             Grammars and themes apply at once; language servers and scripts with the next start.\n",
        );
        text
    }

    /// An open `:packages` tab follows installs and uninstalls.
    fn refresh_packages_view(&mut self) {
        let text = self.packages_text();
        let same = |d: &crate::doc::Doc| {
            d.canon.is_none()
                && d.editor.buffer.is_read_only()
                && d.editor.buffer.title().as_deref() == Some("Packages")
        };
        if let Some(i) = self.find_doc(same)
            && let Some(d) = self.doc_at_mut(i)
        {
            d.replace_view("Packages", &text);
        }
    }
}
