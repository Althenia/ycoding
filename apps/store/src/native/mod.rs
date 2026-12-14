mod provenance;

pub use provenance::{IMPORTER_VERSION, ProvenanceTable, Report, TableSummary};

use crate::{
    Catalog, TableDeclaration, analytics, coordination, database_format, mcp_events,
    model_incident, project, resources, session,
};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatabaseKind {
    Core,
    Bootstrap,
    Meeting,
}

pub fn catalog(kind: DatabaseKind) -> Catalog {
    if kind == DatabaseKind::Meeting {
        return crate::meeting::CATALOG;
    }
    static CORE: OnceLock<Vec<TableDeclaration>> = OnceLock::new();
    const BOOTSTRAP: &[TableDeclaration] = &[
        TableDeclaration::of::<database_format::MigrationTable>(),
        TableDeclaration::of::<database_format::DatabaseFormatTable>(),
        TableDeclaration::of::<ProvenanceTable>(),
    ];
    if kind == DatabaseKind::Bootstrap {
        return Catalog::new(1, BOOTSTRAP);
    }
    Catalog::new(
        14,
        CORE.get_or_init(|| {
            project::TABLES
                .iter()
                .chain(session::TABLES)
                .chain(session::TRANSCRIPT_TABLES)
                .chain(session::DIAGNOSTIC_TABLES)
                .chain(session::diagnostics::TABLES)
                .chain(session::prepared::TABLES)
                .chain([
                    &TableDeclaration::of::<session::collection::PageTable>(),
                    &TableDeclaration::of::<session::collection::OverflowTable>(),
                    &TableDeclaration::of::<session::attachment::ReferenceTable>(),
                ])
                .chain(coordination::TABLES)
                .chain(crate::usage_cells::TABLES)
                .chain(database_format::TABLES)
                .chain(resources::TABLES)
                .chain(model_incident::TABLES)
                .chain(model_incident::PROJECTION_TABLES)
                .chain(mcp_events::TABLES)
                .chain(crate::workspace_view::TABLES)
                .copied()
                .chain([
                    TableDeclaration::of::<analytics::facts::FactTable>(),
                    TableDeclaration::of::<analytics::facts::BackfillTable>(),
                    TableDeclaration::of::<analytics::facts::CursorTable>(),
                    TableDeclaration::of::<analytics::DeliveryTable>(),
                    TableDeclaration::of::<analytics::IntentTable>(),
                    TableDeclaration::of::<ProvenanceTable>(),
                ])
                .collect()
        }),
    )
}
