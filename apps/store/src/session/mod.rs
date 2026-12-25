pub mod attachment;
pub mod captured;
mod cleanup;
pub(crate) mod codec;
pub mod collection;
mod compaction_source;
pub mod diagnostics;
mod operations;
pub mod prepared;
pub(crate) mod shorten;
mod tables;
pub mod transcript;
pub use cleanup::*;
pub use codec::Document;
pub use compaction_source::*;
pub use operations::*;
pub use tables::*;

use crate::TableDeclaration;

pub const TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<SequenceTable>(),
    TableDeclaration::of::<EventTable>(),
    TableDeclaration::of::<SessionTable>(),
    TableDeclaration::of::<MessageTable>(),
    TableDeclaration::of::<PendingTable>(),
    TableDeclaration::of::<AdmissionReceiptTable>(),
    TableDeclaration::of::<AttachmentRetirementTable>(),
    TableDeclaration::of::<TodoTable>(),
    TableDeclaration::of::<TodoStateTable>(),
    TableDeclaration::of::<FileChangeTable>(),
    TableDeclaration::of::<TaskTable>(),
    TableDeclaration::of::<NotificationTable>(),
    TableDeclaration::of::<ManifestTable>(),
    TableDeclaration::of::<JobTable>(),
    TableDeclaration::of::<RevisionTable>(),
    TableDeclaration::of::<ContextStateTable>(),
    TableDeclaration::of::<ExclusionTable>(),
    TableDeclaration::of::<InstructionEntryTable>(),
    TableDeclaration::of::<InstructionBlobTable>(),
    TableDeclaration::of::<InstructionStateTable>(),
];

pub(crate) mod tool_result;

pub const DIAGNOSTIC_TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<DiagnosticMessageTable>(),
    TableDeclaration::of::<crate::resources::DiagnosticRequestTable>(),
];

pub const TRANSCRIPT_TABLES: &[TableDeclaration] = &[
    TableDeclaration::of::<TranscriptRowTable>(),
    TableDeclaration::of::<TranscriptBodyTable>(),
    TableDeclaration::of::<TranscriptCheckpointTable>(),
    TableDeclaration::of::<TranscriptEpochTable>(),
    TableDeclaration::of::<TranscriptRebuildTable>(),
    TableDeclaration::of::<TranscriptRetirementTable>(),
];
