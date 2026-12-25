#[allow(clippy::large_enum_variant)]
pub mod v5 {
    include!(concat!(env!("OUT_DIR"), "/ycoding.v5.rs"));
}
include!(concat!(env!("OUT_DIR"), "/digest.rs"));
include!(concat!(env!("OUT_DIR"), "/operations.rs"));
include!(concat!(env!("OUT_DIR"), "/role_allowlists.rs"));
include!(concat!(env!("OUT_DIR"), "/domain_obligations.rs"));
include!(concat!(env!("OUT_DIR"), "/public_events.rs"));
mod asset;
pub mod connection;
mod contract_hash;
pub mod domain_json;
pub use asset::{Asset, AssetMetadata};
mod field_constraints;
pub use field_constraints::Constraints;
mod table_bin;
pub mod transcript;
mod validate;
pub mod voice;
pub use validate::limits;
pub use validate::{
    WireConnection, WireError, decode_compatible, decode_lossless, decode_strict, encode_lossless,
    field_count, validate_binary, validate_compatible,
};
