//! Skink core: text buffer, cursor, command registry. No UI or I/O beyond
//! reading files, so everything here is testable headless.

pub mod buffer;
pub mod command;
pub mod disktext;
pub mod editor;
pub mod fold;
mod grapheme;
pub mod history;
pub mod lineops;
pub mod location;
pub mod multi;
pub mod search;
pub mod smart;
pub mod snippet;
pub mod wrap;

pub use buffer::{
    Access, Buffer, ByteEdit, DiskChange, DiskStamp, Encoding, LineEnding, ReadOnly, TextPoint,
};
pub use command::{Command, CommandRegistry};

/// The program resume protocol's token (OSC 7577). Skink reports for itself,
/// so the programs it starts must not inherit it: a language server, agent
/// or debug adapter could otherwise register a command that the outer
/// terminal later runs. Terminal tabs get a token of their own.
pub const RESUME_TOKEN_VAR: &str = "OSC7577_TOKEN";
pub use editor::{Conflict, Cursor, Editor, Request, Resolution, Unit, ViewState};
pub use fold::{Fold, Folds};
pub use lineops::TextCase;
pub use location::{Location, parse_location};
pub use multi::{Order, Scope, Sel};
pub use search::{Case, MatchCount, SearchOptions, Within, replace_in_text};
pub use smart::{BlockStart, Indent, SaveRules, Tidy};
pub use snippet::Snippet;
pub use wrap::{VRow, Wrap};

/// Who provides an external capability (LSP, ACP agents, terminal).
///
/// Every such seam is a trait with a `Local` implementation (Skink does the
/// work itself) and a `Delegated` one (EveryAI does it and Skink asks over the
/// host channel). See `skink-host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Local,
    Delegated,
}
