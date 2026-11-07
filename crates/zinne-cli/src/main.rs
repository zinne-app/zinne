use std::io::IsTerminal as _;

use tokio_util::sync::CancellationToken;
use zinne_cli::{Io, run_cli};

#[tokio::main]
async fn main() {
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            token.cancel();
        }
    });
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let getenv = |name: &str| std::env::var(name).ok();
    let (mut out, mut err) = (std::io::stdout().lock(), std::io::stderr().lock());
    let code = run_cli(
        std::env::args_os().collect(),
        Io {
            out: &mut out,
            err: &mut err,
            getenv: &getenv,
            color,
        },
        cancel,
    )
    .await;
    drop((out, err));
    std::process::exit(code);
}
