use thiserror::Error;

/// A problem reading or interpreting a collection file.
#[derive(Debug, Clone, PartialEq, Error)]
#[error("{}", display(*line, message))]
pub struct FormatError {
    /// 1-based line of the problem, when known.
    pub line: Option<usize>,
    pub message: String,
}

fn display(line: Option<usize>, message: &str) -> String {
    match line {
        Some(n) => format!("line {n}: {message}"),
        None => message.to_string(),
    }
}

impl FormatError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            line: None,
            message: message.into(),
        }
    }
}
