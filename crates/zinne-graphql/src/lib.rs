//! What the query editor knows about GraphQL: completion, hover docs and
//! errors, from the text and the endpoint's schema, and the schema itself as
//! pages to read.
//!
//! The parser takes any text, as most of what an editor holds is half typed,
//! and Zinne's `{{vars}}`, which can stand for anything.

mod analyze;
mod browse;
mod complete;
mod lexer;
mod parser;
mod schema_ext;
mod sdl;

pub use analyze::{Analysis, Problem, Severity, Symbol, analyze};
pub use browse::{Content, Entry, Line, Page, browse, search};
pub use complete::{Completions, Item, ItemKind, complete};
pub use parser::{OperationKind, operation_kind};
pub use sdl::{SdlError, parse_sdl};
