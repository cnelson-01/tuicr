//! C/C++ code intelligence: go to definition, find usages and symbol info
//! from the diff, answered by a language server (clangd).
//!
//! The pieces, from the wire up:
//!
//! - [`protocol`]: `Content-Length` framing, JSON-RPC, and the result
//!   shapes the navigation requests return.
//! - [`uri`]: `file://` URIs.
//! - [`transport`]: the seam to a server ([`transport::Transport`]) and
//!   the child-process implementation.
//! - [`client`]: [`LspClient`], which owns the server on a worker thread
//!   and gives the main thread a non-blocking request / event interface.
//! - [`state`] and [`compile_db`]: the per-repository state directory and
//!   the search for a compile database.
//! - [`cmake`]: `:lsp cmake`, an out-of-tree configure that produces one.
//! - [`server`]: how clangd is started and which files are its business.
//! - [`symbol`]: picking an identifier on a line and finding its column.
//!
//! # Rules this module keeps
//!
//! 1. **Nothing is written to the reviewed repository.** Not by tuicr and
//!    not by the server: clangd is always started with
//!    `--compile-commands-dir=<state>/cdb`, a directory that exists before
//!    it starts, so it never searches the worktree for a database (finding
//!    one there is what makes it write `.cache/clangd` beside it). The
//!    state directory is refused when it lies inside the worktree. No git
//!    command is run from here.
//! 2. **Nothing happens until it is asked for.** Building an [`LspClient`]
//!    spawns no thread, starts no process and touches no file. Importing
//!    this module runs nothing.
//! 3. **The main thread never waits** on the server or on a directory
//!    scan. Requests return an id; results arrive as events.
//! 4. **No orphans, no litter.** Dropping the client sends `shutdown` and
//!    `exit` with a short deadline each and then kills. The server runs
//!    with `--pch-storage=memory`, and its stderr goes to a log in the
//!    state directory.
//! 5. **CMake runs only when asked**, and configures into the state
//!    directory.

pub mod client;
pub mod cmake;
pub mod compile_db;
pub mod protocol;
pub mod server;
pub mod state;
pub mod symbol;
pub mod transport;
pub mod uri;

#[cfg(test)]
mod client_tests;
#[cfg(test)]
pub(crate) mod fake;

pub use client::{
    ClientConfig, DocumentPosition, Event, Hit, IndexState, LspClient, Query, QueryKind,
    QueryResult, RequestError, RequestId, ServerState, Status, SymbolLabel,
};
pub use protocol::Hover;
pub use server::is_c_family;
pub use state::StateDir;
