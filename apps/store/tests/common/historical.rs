#![allow(dead_code)]
use super::{IndexDefinition, TableDeclaration};

pub fn legacy_request(mut bytes: Vec<u8>, version: u8) -> Vec<u8> {
    assert!(matches!(bytes[0], 3 | 4));
    assert!((1..=3).contains(&version));
    for _ in version..bytes[0] {
        assert_eq!(bytes.pop(), Some(0));
    }
    bytes[0] = version;
    bytes
}

pub fn alpha_request(bytes: Vec<u8>, reported: Option<i64>) -> Vec<u8> {
    let mut bytes = legacy_request(bytes, 3);
    bytes[0] = 4;
    bytes.push(u8::from(reported.is_some()));
    if let Some(value) = reported {
        bytes.extend(value.to_be_bytes());
    }
    bytes
}

pub const REMOVED: &[TableDeclaration] = &[
    TableDeclaration {
        name: "project_artifact_scope",
        indexes: &[
            IndexDefinition::unique("project_artifact_scope_id_type_unique"),
            IndexDefinition::unique("project_artifact_scope_storage_id_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_project_scope",
        indexes: &[IndexDefinition::unique(
            "project_artifact_project_scope_project_id_idx",
        )],
    },
    TableDeclaration {
        name: "project_artifact_global_scope",
        indexes: &[IndexDefinition::unique(
            "project_artifact_global_scope_singleton_idx",
        )],
    },
    TableDeclaration {
        name: "project_artifact",
        indexes: &[IndexDefinition::secondary(
            "project_artifact_scope_stage_kind_updated_idx",
        )],
    },
    TableDeclaration {
        name: "project_artifact_version",
        indexes: &[
            IndexDefinition::unique("project_artifact_version_owner_unique"),
            IndexDefinition::unique("project_artifact_version_digest_owner_unique"),
            IndexDefinition::unique("project_artifact_version_write_unique"),
            IndexDefinition::unique("project_artifact_version_scope_kind_id_digest_idx"),
            IndexDefinition::secondary("project_artifact_version_scope_kind_id_created_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_trash",
        indexes: &[
            IndexDefinition::unique("project_artifact_trash_scope_kind_id_idx"),
            IndexDefinition::secondary("project_artifact_trash_purge_after_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_operation",
        indexes: &[
            IndexDefinition::unique("project_artifact_operation_request_idx"),
            IndexDefinition::unique("project_artifact_operation_automatic_retry_idx"),
            IndexDefinition::unique("project_artifact_operation_active_artifact_idx"),
            IndexDefinition::secondary("project_artifact_operation_recovery_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_activation",
        indexes: &[
            IndexDefinition::unique("project_artifact_activation_identity_idx"),
            IndexDefinition::unique("project_artifact_activation_sessionless_identity_idx"),
            IndexDefinition::secondary("project_artifact_activation_session_open_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_observation",
        indexes: &[
            IndexDefinition::unique("project_artifact_observation_version_terminal_idx"),
            IndexDefinition::unique("project_artifact_observation_version_session_absent_idx"),
            IndexDefinition::unique("project_artifact_observation_sessionless_absent_idx"),
            IndexDefinition::secondary(
                "project_artifact_observation_version_eligible_observed_idx",
            ),
        ],
    },
    TableDeclaration {
        name: "project_artifact_terminal",
        indexes: &[
            IndexDefinition::unique("project_artifact_terminal_message_identity_idx"),
            IndexDefinition::unique("project_artifact_terminal_boundary_identity_idx"),
            IndexDefinition::secondary("project_artifact_terminal_cohort_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_feedback",
        indexes: &[IndexDefinition::secondary(
            "project_artifact_feedback_version_created_idx",
        )],
    },
    TableDeclaration {
        name: "project_artifact_write",
        indexes: &[
            IndexDefinition::secondary("project_artifact_write_scope_created_idx"),
            IndexDefinition::secondary("project_artifact_write_session_created_idx"),
        ],
    },
    TableDeclaration {
        name: "project_artifact_legacy_cleanup",
        indexes: &[],
    },
];

fn prepared(name: &str) -> bool {
    matches!(
        name,
        "session_skill_winner"
            | "session_skill_barrier"
            | "session_request_account"
            | "session_request_reset"
    )
}

pub fn with_removed(tables: &[TableDeclaration]) -> Vec<TableDeclaration> {
    tables
        .iter()
        .chain(REMOVED)
        .copied()
        .filter(|table| !table.name.starts_with("session_transcript_"))
        .filter(|table| !prepared(table.name) && !table.name.starts_with("session_diagnostic_"))
        .filter(|table| {
            !matches!(
                table.name,
                "session_collection_page"
                    | "session_collection_overflow"
                    | "session_attachment_reference"
                    | "model_incident_rollup"
                    | "model_incident_bucket"
                    | "model_incident_point"
                    | "model_incident_guidance_request"
                    | "coordination_work_archive"
            )
        })
        .map(super::before_read_projections)
        .collect()
}

pub fn removed(name: &str) -> bool {
    REMOVED
        .iter()
        .any(|table| table.name == name || table.indexes.iter().any(|index| index.name == name))
}

pub fn retained<V>(dump: &std::collections::BTreeMap<String, V>) -> usize {
    dump.keys().filter(|name| !removed(name)).count()
}

const USAGE_VIEWS: &[&str] = &[
    "usage_fact",
    "usage_fact_backfill",
    "consumer_cursor",
    "workspace_view",
    "workspace_view_source",
    "external_invocation",
    "session_admission_receipt",
    "session_attachment_retirement",
    "provider_quota_snapshot",
    "provider_quota_sample",
];

pub fn v5_tables(target: &[TableDeclaration]) -> Vec<TableDeclaration> {
    target
        .iter()
        .copied()
        .filter(|table| {
            !matches!(
                table.name,
                "session_collection_page"
                    | "session_collection_overflow"
                    | "session_attachment_reference"
                    | "model_incident_rollup"
                    | "model_incident_bucket"
                    | "model_incident_point"
                    | "model_incident_guidance_request"
                    | "coordination_work_archive"
            ) && !USAGE_VIEWS.contains(&table.name)
                && !table.name.starts_with("session_transcript_")
                && !prepared(table.name)
                && !table.name.starts_with("session_diagnostic_")
        })
        .map(super::before_read_projections)
        .collect()
}

pub fn predecessor_tables(target: &[TableDeclaration]) -> Vec<TableDeclaration> {
    with_removed(&v5_tables(target))
}
