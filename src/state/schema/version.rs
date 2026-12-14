use anyhow::{Context, Result};
use rusqlite::Connection;
use std::fmt;

pub(super) const SCHEMA_VERSION: u32 = 29;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SchemaMismatch {
    Unstamped,
    Older { found: u32, expected: u32 },
    Newer { found: u32, expected: u32 },
}

impl fmt::Display for SchemaMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unstamped => write!(f, "existing state.db has no schema version stamp"),
            Self::Older { found, expected } => write!(
                f,
                "schema version {found} does not match this binary's version {expected} (no in-place migrations)"
            ),
            Self::Newer { found, expected } => write!(
                f,
                "schema version {found} is newer than this binary's version {expected}"
            ),
        }
    }
}

pub(super) fn read(conn: &Connection) -> Result<u32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .context("reading schema user_version")
}

pub(super) fn stamp(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)
        .context("stamping schema version")
}

pub(super) fn inspect(conn: &Connection) -> Result<Option<SchemaMismatch>> {
    let version = read(conn)?;
    let has_tables = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sqlite_master
                WHERE type='table' AND name NOT LIKE 'sqlite_%'
            )",
            [],
            |row| row.get::<_, bool>(0),
        )
        .context("checking for existing schema tables")?;

    if version == 0 && !has_tables {
        return Ok(None);
    }
    if version == 0 {
        return Ok(Some(SchemaMismatch::Unstamped));
    }
    if version < SCHEMA_VERSION {
        return Ok(Some(SchemaMismatch::Older {
            found: version,
            expected: SCHEMA_VERSION,
        }));
    }
    if version > SCHEMA_VERSION {
        return Ok(Some(SchemaMismatch::Newer {
            found: version,
            expected: SCHEMA_VERSION,
        }));
    }
    Ok(None)
}
