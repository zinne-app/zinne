use std::io;
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum PostmanError {
    #[error("could not read {}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: {message}", path.display())]
    Parse { path: PathBuf, message: String },
    #[error("{} is not a Postman file", .0.display())]
    NotPostman(PathBuf),
    #[error("Postman v1 collections aren't supported; re-export it from Postman as v2.1")]
    V1Collection,
    #[error("{} is a Postman {found}, not a collection", path.display())]
    NotACollection { path: PathBuf, found: &'static str },
    #[error("{} is a Postman collection, not an environment or globals file", .0.display())]
    NotAnEnvironment(PathBuf),
}
