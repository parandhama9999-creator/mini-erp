//! Versioned schema. `PRAGMA user_version` records which migrations ran,
//! so a newer app can upgrade an older database in place.
//!
//! INTEGER columns for quantities, rates and money hold millionths.

use rusqlite::Connection;

use crate::{rule, Result};

const MIGRATIONS: &[&str] = &[include_str!("schema_v1.sql"), include_str!("schema_v2.sql")];

/// Returns true if anything was upgraded.
pub fn migrate(conn: &Connection) -> Result<bool> {
    let current: usize = conn.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? as usize;
    if current > MIGRATIONS.len() {
        return rule("This data was last used with a newer version of Mini ERP. Install the latest version, then open it again.");
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(current < MIGRATIONS.len())
}
