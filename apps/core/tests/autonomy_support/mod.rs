use ycoding_store::{
    Catalog, Metadata, Options, Store, TableDeclaration, analytics, coordination, project, session,
};

const CATALOG: Catalog = Catalog::new(
    1,
    &[
        TableDeclaration::of::<project::ProjectTable>(),
        TableDeclaration::of::<project::WorkspaceTable>(),
        TableDeclaration::of::<project::PermissionTable>(),
        TableDeclaration::of::<session::SequenceTable>(),
        TableDeclaration::of::<session::EventTable>(),
        TableDeclaration::of::<session::SessionTable>(),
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
        TableDeclaration::of::<session::PendingTable>(),
        TableDeclaration::of::<session::collection::PageTable>(),
        TableDeclaration::of::<session::attachment::ReferenceTable>(),
        TableDeclaration::of::<session::AdmissionReceiptTable>(),
        TableDeclaration::of::<session::TaskTable>(),
        TableDeclaration::of::<session::NotificationTable>(),
        TableDeclaration::of::<session::TodoTable>(),
        TableDeclaration::of::<session::TodoStateTable>(),
        TableDeclaration::of::<session::FileChangeTable>(),
        TableDeclaration::of::<session::JobTable>(),
        TableDeclaration::of::<session::RevisionTable>(),
        TableDeclaration::of::<session::ContextStateTable>(),
        TableDeclaration::of::<session::InstructionEntryTable>(),
        TableDeclaration::of::<session::InstructionBlobTable>(),
        TableDeclaration::of::<session::InstructionStateTable>(),
        TableDeclaration::of::<ycoding_store::resources::CredentialTable>(),
        TableDeclaration::of::<ycoding_store::resources::KvTable>(),
        TableDeclaration::of::<ycoding_store::resources::RequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageAnalyticsRequestTable>(),
        TableDeclaration::of::<ycoding_store::resources::SequenceTable>(),
        TableDeclaration::of::<ycoding_store::resources::UsageTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationGenerationTable>(),
        TableDeclaration::of::<ycoding_store::resources::ContinuationTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateBlobTable>(),
        TableDeclaration::of::<ycoding_store::resources::StateLinkTable>(),
        TableDeclaration::of::<session::ManifestTable>(),
        TableDeclaration::of::<session::ExclusionTable>(),
        TableDeclaration::of::<analytics::DeliveryTable>(),
        TableDeclaration::of::<analytics::IntentTable>(),
        TableDeclaration::of::<coordination::GroupTable>(),
        TableDeclaration::of::<coordination::MemberTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::IncidentTable>(),
        TableDeclaration::of::<ycoding_store::model_incident::GuidanceClearTable>(),
        TableDeclaration::of::<ycoding_store::resources::MigrationTable>(),
        TableDeclaration::of::<ycoding_store::database_format::MigrationTable>(),
    ],
);

#[allow(dead_code)]
pub fn record(id: &str) -> session::Session {
    session::Session {
        id: id.into(),
        project_id: "prj_one".into(),
        workspace_id: None,
        parent_id: None,
        fork_session_id: None,
        fork_message_id: None,
        fork_seq: None,
        directory: "/project".into(),
        path: None,
        title: "Test".into(),
        cost: 0.0,
        tokens_input: 0,
        tokens_output: 0,
        tokens_reasoning: 0,
        tokens_cache_read: 0,
        tokens_cache_write: 0,
        revert: None,
        permission: None,
        autonomy: None,
        autonomy_revision: 0,
        orchestration_revision: 0,
        agent: None,
        model: None,
        profile_binding: None,
        daybreak: None,
        time_created: 1,
        time_updated: 1,
        time_archived: None,
        time_removed: None,
        time_active: None,
        time_pinned: None,
        time_suspended: None,
        usage_pruned_through: None,
        origin: None,
        scope: "bound".into(),
    }
}

#[allow(dead_code)]
pub fn store() -> Store {
    let store = Store::disposable(Options::core(), CATALOG, Metadata::new([7; 16], 1)).unwrap();
    store
        .submit(|tx| {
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
        })
        .unwrap()
        .wait()
        .unwrap();
    store
}

#[allow(dead_code)]
pub async fn stage_revert(sessions: &ycoding_core::session::store::Service, session: &str) {
    sessions
        .publish(session::NewEvent {
            id: format!("evt_stage_{session}").into(),
            aggregate_id: session.into(),
            created: 50,
            type_: "session.revert.staged.1".into(),
            data: ycoding_schema::parse_json(&format!(
                r#"{{"sessionID":"{session}","revert":{{"messageID":"msg_boundary","files":[]}}}}"#
            ))
            .unwrap(),
        })
        .await
        .unwrap();
}
