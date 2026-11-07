//! Command-line arguments.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser, Debug)]
#[command(
    name = "zinne-cli",
    version,
    about = "Run Zinne collections headless, for CI"
)]
pub struct Cli {
    #[command(subcommand)]
    pub cmd: Cmd,
}

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Run a collection, or one folder of it, like the app's runner.
    Run(RunArgs),
}

#[derive(Args, Debug)]
pub struct RunArgs {
    /// The collection folder (the one holding `collection.toml`).
    pub collection: PathBuf,
    /// Run only this folder of the collection, e.g. `users/admin`.
    #[arg(long)]
    pub folder: Option<String>,
    /// The environment to run under. Without it, none is used.
    #[arg(short = 'e', long)]
    pub env: Option<String>,
    /// An extra variable, above the environment and collection values.
    #[arg(long = "var", value_name = "NAME=VALUE")]
    pub vars: Vec<String>,
    /// A secret for the environment. Without `=VALUE` it is read from the
    /// environment variable NAME. Masked in every output.
    #[arg(long = "secret", value_name = "NAME[=VALUE]")]
    pub secrets: Vec<String>,
    /// A CSV or JSON data file; each row is one iteration.
    #[arg(short = 'd', long, value_name = "FILE")]
    pub data: Option<PathBuf>,
    /// How many iterations (default: the data file's row count, else 1).
    #[arg(short = 'n', long, value_parser = clap::value_parser!(u32).range(1..))]
    pub iterations: Option<u32>,
    /// Milliseconds to wait between steps.
    #[arg(long, value_name = "MS", default_value_t = 0)]
    pub delay: u64,
    /// Stop at the first failed step.
    #[arg(long)]
    pub bail: bool,
    /// A report to write; pair each with an `--out`, in order.
    #[arg(long = "reporter", value_enum)]
    pub reporters: Vec<Reporter>,
    /// Where the matching `--reporter` writes.
    #[arg(long = "out", value_name = "FILE")]
    pub outs: Vec<PathBuf>,
    /// Default request timeout in milliseconds.
    #[arg(long, value_name = "MS", default_value_t = 30_000)]
    pub timeout: u64,
    /// Skip TLS certificate verification.
    #[arg(long)]
    pub insecure: bool,
    /// An extra CA certificate (PEM) to trust.
    #[arg(long, value_name = "PEM")]
    pub ca_file: Option<PathBuf>,
    /// Print the scripts' console output for every step.
    #[arg(long)]
    pub verbose: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Reporter {
    Junit,
    Json,
}

/// Splits `NAME=VALUE`; `None` when there is no `=` or the name is empty.
pub fn split_pair(s: &str) -> Option<(&str, &str)> {
    s.split_once('=').filter(|(name, _)| !name.is_empty())
}
