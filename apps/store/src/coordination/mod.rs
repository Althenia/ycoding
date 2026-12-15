use crate::session::codec;
mod operations;
mod tables;

pub use operations::{delete, members, members_in, remove_session};
pub use tables::{Group, GroupTable, Member, MemberTable, WorkArchive, WorkArchiveTable};

pub const WORK_PREFIX: &str = "coordination.work.";

pub fn work_name(group: &ycoding_schema::LosslessString) -> ycoding_schema::LosslessString {
    group_key(WORK_PREFIX, group)
}

pub fn context_name(group: &ycoding_schema::LosslessString) -> ycoding_schema::LosslessString {
    group_key("coordination.context.", group)
}

fn group_key(
    prefix: &str,
    group: &ycoding_schema::LosslessString,
) -> ycoding_schema::LosslessString {
    ycoding_schema::LosslessString::from_utf16(
        prefix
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
