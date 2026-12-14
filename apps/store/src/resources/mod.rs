use crate::session::codec;
mod operations;
mod records;
pub use operations::*;
pub(crate) use operations::{remove_revision_children, remove_session_children};
pub use records::*;

use crate::{Error, TableDeclaration, Write, analytics};

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<CredentialTable>(),
    TableDeclaration::of::<KvTable>(),
    TableDeclaration::of::<ExternalInvocationTable>(),
    TableDeclaration::of::<ShellTable>(),
    TableDeclaration::of::<ConsentTable>(),
    TableDeclaration::of::<MigrationTable>(),
    TableDeclaration::of::<SequenceTable>(),
    TableDeclaration::of::<ContinuationGenerationTable>(),
    TableDeclaration::of::<ContinuationTable>(),
    TableDeclaration::of::<StateBlobTable>(),
    TableDeclaration::of::<StateLinkTable>(),
    TableDeclaration::of::<RequestTable>(),
    TableDeclaration::of::<UsageAnalyticsRequestTable>(),
    TableDeclaration::of::<UsageTable>(),
    TableDeclaration::of::<LatencyTable>(),
    TableDeclaration::of::<ProviderQuotaSnapshotTable>(),
    TableDeclaration::of::<ProviderQuotaSampleTable>(),
];

pub(crate) fn request_changed<T: crate::TableSpec>(
    tx: &mut Write<'_>,
    old: Option<&T::Record>,
    new: Option<&T::Record>,
) -> Result<(), Error> {
    if tx.registered::<crate::session::prepared::AccountTable>() {
        crate::session::prepared::accounts(
            tx,
            old.and_then(|r| (r as &dyn std::any::Any).downcast_ref::<Request>()),
            new.and_then(|r| (r as &dyn std::any::Any).downcast_ref::<Request>()),
        )?;
    }
    if !tx.registered::<DiagnosticRequestTable>() {
        return Ok(());
    }
    if let Some(row) = new.and_then(|row| (row as &dyn std::any::Any).downcast_ref::<Request>()) {
        DiagnosticRequestTable::put(tx, &DiagnosticRequest::project(row))?;
    } else if let Some(row) = old {
        tx.delete::<DiagnosticRequestTable>(&T::primary_key(row))?;
    }
    Ok(())
}

pub(crate) fn source_changed(
    tx: &mut Write<'_>,
    source: &'static str,
    identity: Vec<u8>,
    delete: bool,
) -> Result<(), Error> {
    analytics::record(
        tx,
        analytics::Change {
            source,
            identity,
            delete,
        },
    )?;
    Ok(())
}
