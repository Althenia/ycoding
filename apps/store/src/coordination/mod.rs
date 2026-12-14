use crate::session::codec;
mod operations;
mod tables;

pub use operations::{delete, members, members_in, remove_session};
pub use tables::{Group, GroupTable, Member, MemberTable, WorkArchive, WorkArchiveTable};

pub const WORK_PREFIX: &str = "coordination.work.";

pub fn work_name(group: &ycoding_schema::LosslessString) -> ycoding_schema::LosslessString {
    ycoding_schema::LosslessString::from_utf16(
        WORK_PREFIX
            .encode_utf16()
            .chain(group.code_units())
            .collect::<Vec<_>>(),
    )
}

pub const TABLES: &[crate::TableDeclaration] = &[
    crate::TableDeclaration::of::<GroupTable>(),
    crate::TableDeclaration::of::<MemberTable>(),
    crate::TableDeclaration::of::<WorkArchiveTable>(),
];
