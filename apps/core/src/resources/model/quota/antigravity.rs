use super::{Error, normalize_antigravity};
use crate::tools::builtin::antigravity::{self as cli, CatalogSource};
use ycoding_schema::provider_usage::Snapshot;

pub async fn load_antigravity(source: &CatalogSource, now: i64) -> Result<Snapshot, Error> {
    let stdout = source.usage().await.map_err(|error| match error {
        cli::Error::MissingExecutable | cli::Error::InvalidCatalogLocation => {
            Error::ClientUnavailable
        }
        cli::Error::AuthenticationRequired => Error::ClientUnauthorized,
        _ => Error::Client,
    })?;
    let text = std::str::from_utf8(&stdout).map_err(|_| Error::InvalidResponse)?;
    let response = ycoding_schema::parse_json(text.trim()).map_err(|_| Error::InvalidResponse)?;
    normalize_antigravity(now, &response)
}
