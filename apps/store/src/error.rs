use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Storage(redb::Error),
    CommitUncertain(redb::CommitError),
    RollbackFailed(redb::StorageError),
    InvalidConfiguration(&'static str),
    Incompatible(&'static str),
    UnregisteredTable(&'static str),
    UnregisteredIndex,
    UniqueViolation {
        index: &'static str,
    },
    TransactionAborted,
    QueueFull,
    SnapshotLimit,
    StorageBudgetExceeded,
    DiskFull,
    WriterFenced,
    WriterPanicked,
    Closed,
    Reentrant,
    Rejected(&'static str),
    Domain {
        kind: &'static str,
        message: &'static str,
    },
    Record(Box<dyn std::error::Error + Send + Sync>),
}

impl Error {
    pub fn stops_start(&self) -> bool {
        match self {
            Self::Io(_)
            | Self::Storage(_)
            | Self::CommitUncertain(_)
            | Self::RollbackFailed(_)
            | Self::DiskFull
            | Self::StorageBudgetExceeded
            | Self::WriterFenced
            | Self::WriterPanicked
            | Self::Closed
            | Self::QueueFull
            | Self::SnapshotLimit
            | Self::InvalidConfiguration(_)
            | Self::UnregisteredTable(_)
            | Self::UnregisteredIndex
            | Self::Reentrant
            | Self::TransactionAborted => true,
            Self::Incompatible(_)
            | Self::Record(_)
            | Self::Rejected(_)
            | Self::Domain { .. }
            | Self::UniqueViolation { .. } => false,
        }
    }

    /// Operator-facing startup diagnostic. Raw codec, filesystem and redb
    /// errors may contain paths, table contents or other private data.
    pub fn startup_guidance(&self) -> String {
        match self {
            Self::Storage(redb::Error::DatabaseAlreadyOpen) =>
                "Another process holds the store. Stop its owner before retrying.".into(),
            Self::Storage(redb::Error::UpgradeRequired(version)) =>
                format!("The redb physical format (version {version}) requires a compatible conversion tool. Keep the original and test conversion on a copy."),
            Self::StorageBudgetExceeded =>
                "The store, backup and staging operation would exceed the 64 GiB canonical storage budget. Inspect their apparent sizes and preserve the entire family before recovery.".into(),
            Self::CommitUncertain(redb::CommitError::Storage(redb::StorageError::Io(e)))
                if e.kind() == std::io::ErrorKind::StorageFull ||
                    e.get_ref().is_some_and(|source| source.is::<crate::budget::Exhausted>()) =>
                "A store commit could not confirm durability because storage capacity was exhausted. Check filesystem space and the 64 GiB family budget, preserve the files and reopen to verify the last committed state.".into(),
            Self::Domain { kind: "backup_space", .. } =>
                "The upgrade backup needs free disk space equal to the database size plus 1 GiB. Free disk space and retry.".into(),
            Self::Io(e) | Self::Storage(redb::Error::Io(e)) if e.kind() == std::io::ErrorKind::StorageFull =>
                "The filesystem is full. Free disk space and retry with the store and its backups in place.".into(),
            Self::Io(e) | Self::Storage(redb::Error::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied =>
                "Access to the store or its backup was denied. Check directory and file ownership before retrying.".into(),
            Self::Incompatible(reason) | Self::Rejected(reason) =>
                format!("Store validation failed ({reason}). Keep the complete store and backup files. Verify the selected database and runtime version on a disposable copy."),
            _ => "The YCoding data store is unreadable or uses an unsupported format. Keep the store and all backups. Inspect a disposable copy with the originating runtime.".into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "store IO: {error}"),
            Self::Storage(error) => write!(f, "redb: {error}"),
            Self::CommitUncertain(error) => write!(
                f,
                "commit outcome uncertain; reopen and reconcile before mutation: {error}"
            ),
            Self::RollbackFailed(error) => write!(f, "rollback failed; writer fenced: {error}"),
            Self::InvalidConfiguration(reason) => {
                write!(f, "invalid store configuration: {reason}")
            }
            Self::Incompatible(reason) => write!(f, "incompatible storage: {reason}"),
            Self::UnregisteredTable(name) => write!(f, "unregistered table: {name}"),
            Self::UnregisteredIndex => f.write_str("unregistered index"),
            Self::UniqueViolation { index } => write!(f, "uniqueness violation: {index}"),
            Self::TransactionAborted => f.write_str("transaction aborted after a failed operation"),
            Self::QueueFull => f.write_str("storage request queue full"),
            Self::SnapshotLimit => f.write_str("read snapshot limit reached"),
            Self::StorageBudgetExceeded => f.write_str("canonical storage budget exhausted"),
            Self::DiskFull => f.write_str(
                "Not sent: less than 256 MB free on this disk. Free some space, then send again.",
            ),
            Self::WriterFenced => {
                f.write_str("writer fenced; close, reopen and reconcile before mutation")
            }
            Self::WriterPanicked => f.write_str("writer operation panicked; writer fenced"),
            Self::Closed => f.write_str("store closed"),
            Self::Reentrant => f.write_str("cannot wait for storage on its writer thread"),
            Self::Rejected(reason) => write!(f, "transaction rejected: {reason}"),
            Self::Domain { kind, message } => write!(f, "domain rejection ({kind}): {message}"),
            Self::Record(error) => write!(f, "record codec: {error}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Storage(error) => Some(error),
            Self::CommitUncertain(error) => Some(error),
            Self::RollbackFailed(error) => Some(error),
            Self::Record(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        if error
            .get_ref()
            .is_some_and(|source| source.is::<crate::budget::Exhausted>())
        {
            Self::StorageBudgetExceeded
        } else {
            Self::Io(error)
        }
    }
}

macro_rules! storage_error {
    ($($error:ty),+ $(,)?) => { $(
        impl From<$error> for Error {
            fn from(error: $error) -> Self {
                match error.into() {
                    redb::Error::Io(error) if error.get_ref().is_some_and(|source| source.is::<crate::budget::Exhausted>()) => Self::StorageBudgetExceeded,
                    error => Self::Storage(error),
                }
            }
        }
    )+ };
}
storage_error!(
    redb::BackendError,
    redb::CompactionError,
    redb::DatabaseError,
    redb::StorageError,
    redb::TableError,
    redb::TransactionError,
    redb::SetDurabilityError
);
