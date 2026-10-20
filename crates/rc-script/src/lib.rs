//! Headless script sandbox: Postman-style pre-request and post-response
//! scripts run in QuickJS, one fresh runtime per phase. No GPUI.

mod engine;
mod types;

pub use engine::run_phase;
pub use types::*;
