use super::ddl;
use anyhow::{Context, Result};
use rusqlite::Connection;
use std::fmt;
use std::sync::OnceLock;

pub(super) const SCHEMA_VERSION: i32 = 1;

type SchemaObject = (String, String, String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::state) enum SchemaMismatch {
    Unstamped,
    VersionMismatch { found: i32, expected: i32 },
    SchemaDrift,
}

impl fmt::Display for SchemaMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unstamped => write!(f, "existing state.db has no schema version stamp"),
            Self::VersionMismatch { found, expected } => write!(
                f,
                "schema version {found} does not match expected version {expected}"
            ),
            Self::SchemaDrift => write!(
                f,
                "existing state.db schema does not match the canonical v{SCHEMA_VERSION} schema"
            ),
        }
    }
}

pub(super) fn read(conn: &Connection) -> Result<i32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .context("reading schema user_version")
}

pub(super) fn stamp(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)
        .context("stamping schema version")
}

pub(super) fn inspect(conn: &Connection) -> Result<Option<SchemaMismatch>> {
    let version = read(conn)?;
    let objects = read_schema_objects(conn)?;

    if version == 0 && objects.is_empty() {
        return Ok(None);
    }
    if version == 0 {
        return Ok(Some(SchemaMismatch::Unstamped));
    }
    if version != SCHEMA_VERSION {
        return Ok(Some(SchemaMismatch::VersionMismatch {
            found: version,
            expected: SCHEMA_VERSION,
        }));
    }
    if objects.as_slice() != canonical_schema_objects() {
        return Ok(Some(SchemaMismatch::SchemaDrift));
    }
    Ok(None)
}

fn read_schema_objects(conn: &Connection) -> Result<Vec<SchemaObject>> {
    let mut stmt = conn
        .prepare(
            "SELECT type, name, tbl_name, COALESCE(sql, '')
             FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%'
             ORDER BY type, name",
        )
        .context("reading sqlite_master schema objects")?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .context("collecting sqlite_master schema objects")?;
    Ok(rows)
}

fn canonical_schema_objects() -> &'static [SchemaObject] {
    static CANONICAL: OnceLock<Vec<SchemaObject>> = OnceLock::new();
    CANONICAL
        .get_or_init(|| {
            let conn = Connection::open_in_memory().expect("open in-memory reference schema db");
            for part in ddl::SCHEMA_PARTS {
                conn.execute_batch(part)
                    .expect("apply canonical DDL to reference schema db");
            }
            read_schema_objects(&conn).expect("read canonical reference schema objects")
        })
        .as_slice()
}
