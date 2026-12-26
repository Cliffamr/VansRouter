//! Databases of other programs.

use rusqlite::{params, Connection};
use std::path::Path;
use vr_core::js::{self, Value};

/// Puts a key where Oh My Pi (`omp`) keeps those of its providers.
pub fn remember_key(file: &Path, provider: &str, data: &Value) -> rusqlite::Result<()> {
    let db = Connection::open(file)?;
    let now = js::now_s() as f64;
    let mut forget = db.prepare("DELETE FROM auth_credentials WHERE provider = ?")?;
    forget.execute([provider])?;
    let sql = "INSERT INTO auth_credentials (provider, credential_type, data, disabled_cause, identity_key, created_at, updated_at) VALUES (?, ?, ?, NULL, NULL, ?, ?)";
    db.execute(sql, params![provider, "api_key", js::stringify(data), now, now])?;
    Ok(())
}
