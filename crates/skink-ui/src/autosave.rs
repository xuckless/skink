//! Auto-save (`"autosave"`): changed files are saved a moment after the last
//! edit, or when their tab or the window loses focus. Anything that would
//! need a question (no name yet, changed on disk, no permission) is left for
//! the user's own save.

use crate::{App, disk::DiskWatch, doc::Doc, doc::DocKind};
use skink_config::AutoSave;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_secs(1);

/// The delayed save of one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSaveState {
    /// Clean, or not a document auto-save handles.
    Idle,
    /// Edited (revision `rev`): save when nothing changed until `at`.
    Due { rev: u64, at: Instant },
    /// Saving revision `rev` failed: wait for the next edit.
    Failed { rev: u64 },
}

/// A file of the user's own that a plain save would write without asking.
fn eligible(d: &Doc) -> bool {
    let b = &d.editor.buffer;
    matches!(d.kind, DocKind::Text)
        && d.role.lean().is_none()
        && d.canon.is_some()
        && b.is_dirty()
        && !b.is_read_only()
        && d.disk == DiskWatch::InSync
        && !matches!(d.load, crate::bigfile::Load::Loading { .. })
        && b.disk_change() != Some(skink_core::DiskChange::Modified)
}

impl App {
    /// Documents whose time has come, and new edits to wait for.
    pub(crate) fn autosave_tick(&mut self) {
        if self.settings.autosave != AutoSave::AfterDelay {
            return;
        }
        let now = Instant::now();
        let mut due = Vec::new();
        for i in 0..self.tabs.len() {
            let Some(d) = self.doc_at_mut(i) else {
                continue;
            };
            let rev = d.editor.buffer.revision();
            d.autosave = match d.autosave {
                _ if !d.editor.buffer.is_dirty() => AutoSaveState::Idle,
                AutoSaveState::Failed { rev: r } if r == rev => continue,
                AutoSaveState::Due { rev: r, at } if r == rev => {
                    if now >= at {
                        due.push(i);
                    }
                    continue;
                }
                AutoSaveState::Idle | AutoSaveState::Due { .. } | AutoSaveState::Failed { .. } => {
                    AutoSaveState::Due {
                        rev,
                        at: now + DELAY,
                    }
                }
            };
        }
        self.autosave_docs(&due);
    }

    pub(crate) fn autosave_timeout(&self) -> Option<Duration> {
        if self.settings.autosave != AutoSave::AfterDelay {
            return None;
        }
        (0..self.tabs.len())
            .filter_map(|i| match self.doc_at(i)?.autosave {
                AutoSaveState::Due { at, .. } => Some(at.saturating_duration_since(Instant::now())),
                AutoSaveState::Idle | AutoSaveState::Failed { .. } => None,
            })
            .min()
    }

    /// Focus left tab `tab`, or the whole window (`None`).
    pub(crate) fn autosave_on_leave(&mut self, tab: Option<usize>) {
        if self.settings.autosave != AutoSave::OnFocusChange {
            return;
        }
        let tabs: Vec<usize> = match tab {
            Some(i) => vec![i],
            None => (0..self.tabs.len()).collect(),
        };
        self.autosave_docs(&tabs);
    }

    fn autosave_docs(&mut self, tabs: &[usize]) {
        let mut saved = Vec::new();
        for &i in tabs {
            let draft = self.commit_draft();
            let Some(d) = self.doc_at_mut(i) else {
                continue;
            };
            let rev = d.editor.buffer.revision();
            // Saving a commit message commits: that stays the user's move.
            if !eligible(d) || draft == Some(d.id) {
                d.autosave = match d.editor.buffer.is_dirty() {
                    true => AutoSaveState::Failed { rev },
                    false => AutoSaveState::Idle,
                };
                continue;
            }
            d.editor.tidy(skink_core::Tidy::NotCursorLine);
            d.autosave = match d.editor.buffer.save() {
                Ok(()) => {
                    saved.push(i);
                    AutoSaveState::Idle
                }
                Err(e) => {
                    d.editor.message = Some(format!("Auto-save failed: {e}"));
                    AutoSaveState::Failed { rev }
                }
            };
        }
        if saved.is_empty() {
            return;
        }
        self.git_tree_changed();
        self.watch_settings_save();
        self.watch_project_settings_save();
        if saved.contains(&self.cur_doc) {
            self.script_event(crate::script::Event::Save);
        }
    }
}
