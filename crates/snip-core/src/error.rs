use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Unknown entry, failed validation, bad argument. Exit code 1.
    User,
    /// The command was valid but there was nothing to do. Exit code 2.
    Nothing,
    /// Sync or network failure. Exit code 3.
    Sync,
    /// Database or IO failure. Exit code 1.
    Internal,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub kind: Kind,
    pub code: &'static str,
    pub message: String,
}

impl Error {
    pub fn user(code: &'static str, message: impl Into<String>) -> Self {
        Error { kind: Kind::User, code, message: message.into() }
    }

    pub fn nothing(message: impl Into<String>) -> Self {
        Error { kind: Kind::Nothing, code: "nothing_to_do", message: message.into() }
    }

    pub fn sync(message: impl Into<String>) -> Self {
        Error { kind: Kind::Sync, code: "sync_failed", message: message.into() }
    }

    pub fn internal(code: &'static str, message: impl Into<String>) -> Self {
        Error { kind: Kind::Internal, code, message: message.into() }
    }

    pub fn exit_code(&self) -> i32 {
        match self.kind {
            Kind::User | Kind::Internal => 1,
            Kind::Nothing => 2,
            Kind::Sync => 3,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::internal("database", format!("database error: {e}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::internal("io", e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::user("invalid_json", format!("invalid JSON: {e}"))
    }
}

impl From<jiff::Error> for Error {
    fn from(e: jiff::Error) -> Self {
        Error::user("invalid_time", e.to_string())
    }
}
