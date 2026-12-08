//! The error type of the crate.

use std::fmt;

/// An error from rsqlite.
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// The operating system gave an error for a file operation.
    Io(String),
    /// The file is not an SQLite 3 database.
    NotADatabase(String),
    /// The file is an SQLite 3 database, but its content is damaged.
    Corrupt(String),
    /// The file or the SQL uses a feature that rsqlite does not support.
    Unsupported(String),
    /// The SQL text is not correct SQL.
    Syntax(String),
    /// The SQL text is correct SQL, but the database cannot run it. For
    /// example, the SQL names a table that the database does not have.
    Sql(String),
    /// Another connection or another program holds a lock of the database
    /// file that this operation needs (`SQLITE_BUSY`). The operation changed
    /// nothing. A later try can work.
    Busy(String),
}

/// The result type of the crate.
pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(m) => write!(f, "file error: {m}"),
            Error::NotADatabase(m) => write!(f, "file is not a database: {m}"),
            Error::Corrupt(m) => write!(f, "database disk image is malformed: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::Syntax(m) | Error::Sql(m) | Error::Busy(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_has_its_own_message() {
        let text = |e: Error| e.to_string();
        assert_eq!(text(Error::Io("x".into())), "file error: x");
        assert_eq!(
            text(Error::NotADatabase("x".into())),
            "file is not a database: x"
        );
        assert_eq!(
            text(Error::Corrupt("x".into())),
            "database disk image is malformed: x"
        );
        assert_eq!(text(Error::Unsupported("x".into())), "unsupported: x");
        assert_eq!(text(Error::Syntax("x".into())), "x");
        assert_eq!(text(Error::Sql("x".into())), "x");
        assert_eq!(text(Error::Busy("x".into())), "x");
    }

    #[test]
    fn an_io_error_converts() {
        let e: Error = std::io::Error::other("boom").into();
        assert_eq!(e, Error::Io("boom".into()));
    }
}
