//! What the query editor knows about GraphQL: completion, hover docs and
//! errors, from the text and the endpoint's schema.
//!
//! The parser takes any text, as most of what an editor holds is half typed,
//! and Zinne's `{{vars}}`, which can stand for anything.

mod analyze;
mod complete;
mod lexer;
mod parser;
mod schema_ext;
mod sdl;

pub use analyze::{Analysis, Problem, Severity, Symbol, analyze};
pub use complete::{Completions, Item, ItemKind, complete};
pub use sdl::{SdlError, parse_sdl};
