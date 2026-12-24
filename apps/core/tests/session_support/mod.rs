use ycoding_store::{
    Catalog, Metadata, Options, Store, TableDeclaration, analytics, project, session,
};

pub const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<project::ProjectTable>(),
        TableDeclaration::of::<project::WorkspaceTable>(),
        TableDeclaration::of::<project::PermissionTable>(),
        TableDeclaration::of::<session::SequenceTable>(),
        TableDeclaration::of::<session::EventTable>(),
        TableDeclaration::of::<session::SessionTable>(),
        TableDeclaration::of::<ycoding_store::coordination::GroupTable>(),
        TableDeclaration::of::<ycoding_store::coordination::MemberTable>(),
        TableDeclaration::of::<ycoding_store::resources::KvTable>(),
        TableDeclaration::of::<ycoding_store::usage_cells::CellTable>(),
        TableDeclaration::of::<ycoding_store::usage_cells::LeafTable>(),
        TableDeclaration::of::<ycoding_store::usage_cells::SampleTable>(),
        TableDeclaration::of::<ycoding_store::usage_cells::UnpricedTable>(),
        TableDeclaration::of::<ycoding_store::usage_cells::BackfillTable>(),
        TableDeclaration::of::<ycoding_store::analytics::facts::FactTable>(),
        TableDeclaration::of::<ycoding_store::analytics::facts::BackfillTable>(),
        TableDeclaration::of::<ycoding_store::analytics::facts::CursorTable>(),
        TableDeclaration::of::<ycoding_store::workspace_view::ViewTable>(),
        TableDeclaration::of::<ycoding_store::workspace_view::SourceTable>(),
        TableDeclaration::of::<session::MessageTable>(),
        TableDeclaration::of::<session::DiagnosticMessageTable>(),
        TableDeclaration::of::<session::diagnostics::HistoryTable>(),
        TableDeclaration::of::<session::diagnostics::TotalsTable>(),
        TableDeclaration::of::<session::diagnostics::SkillTable>(),
        TableDeclaration::of::<session::prepared::WinnerTable>(),
        TableDeclaration::of::<session::prepared::BarrierTable>(),
        TableDeclaration::of::<session::prepared::AccountTable>(),
        TableDeclaration::of::<session::prepared::ResetTable>(),
        TableDeclaration::of::<ycoding_store::resources::DiagnosticRequestTable>(),
        TableDeclaration::of::<session::TranscriptRowTable>(),
        TableDeclaration::of::<session::TranscriptBodyTable>(),
        TableDeclaration::of::<session::TranscriptCheckpointTable>(),
        TableDeclaration::of::<session::TranscriptEpochTable>(),
        TableDeclaration::of::<session::TranscriptRebuildTable>(),
        TableDeclaration::of::<session::TranscriptRetirementTable>(),
        TableDeclaration::of::<session::TodoTable>(),
        TableDeclaration::of::<session::TodoStateTable>(),
        TableDeclaration::of::<session::PendingTable>(),
        TableDeclaration::of::<session::AdmissionReceiptTable>(),
        TableDeclaration::of::<session::AttachmentRetirementTable>(),
        TableDeclaration::of::<session::attachment::ReferenceTable>(),
        TableDeclaration::of::<session::collection::PageTable>(),
        TableDeclaration::of::<ycoding_store::resources::MigrationTable>(),
        TableDeclaration::of::<session::TaskTable>(),
        TableDeclaration::of::<session::NotificationTable>(),
        TableDeclaration::of::<session::RevisionTable>(),
        TableDeclaration::of::<session::ContextStateTable>(),
        TableDeclaration::of::<session::InstructionEntryTable>(),
        TableDeclaration::of::<session::InstructionBlobTable>(),
        TableDeclaration::of::<session::InstructionStateTable>(),
        TableDeclaration::of::<ycoding_store::resources::CredentialTable>(),
        TableDeclaration::of::<ycoding_store::resources::ConsentTable>(),
        TableDeclaration::of::<ycoding_store::resources::LatencyTable>(),
        TableDeclaration::of::<ycoding_store::resources::ShellTable>(),
        TableDeclaration::of::<ycoding_store::resources::RequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageAnalyticsRequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::SequenceTable>(),
        TableDeclaration::of::<session::FileChangeTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageTable>(),
        TableDeclaration::of::<ycoding_store::resources::ProviderQuotaSnapshotTable>(),
        TableDeclaration::of::<ycoding_store::resources::ProviderQuotaSampleTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationGenerationTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateBlobTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateLinkTable>(),
        TableDeclaration::of::<session::ManifestTable>(),
        TableDeclaration::of::<session::JobTable>(),
        TableDeclaration::of::<session::ExclusionTable>(),
        TableDeclaration::of::<analytics::DeliveryTable>(),
        TableDeclaration::of::<analytics::IntentTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::IncidentTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::GuidanceClearTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::RollupTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::BucketTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::PointTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::GuidanceRequestTable>(),
    ],
);

mod record;
pub use record::record;

pub fn seed(tx: &mut ycoding_store::Write<'_>) -> Result<(), ycoding_store::Error> {
    project::ProjectTable::insert(
        tx,
        &project::Project {
            id: "prj_one".into(),
            worktree: "/project".into(),
            vcs: None,
            name: None,
            icon_url: None,
            icon_url_override: None,
            icon_color: None,
            time_created: 1,
            time_updated: 1,
            time_initialized: None,
            sandboxes: vec![],
            commands: None,
        },
    )?;
    session::SessionTable::insert(tx, &record("ses_one"))?;
    session::SessionTable::insert(tx, &record("ses_two"))
}

pub fn store() -> Store {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([7; 16], 1)).unwrap();
    store.submit(seed).unwrap().wait().unwrap();
    store
}
