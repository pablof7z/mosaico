//! Bulk auxiliary read-model snapshot for `operator_sessions` projection.
//!
//! Avoids N+1 per-session SQLite queries when projecting large session histories.

use super::*;
use std::collections::HashMap;

pub(crate) struct OperatorSessionAux {
    pub(crate) routes: HashMap<String, Vec<String>>,
    pub(crate) handles: HashMap<String, String>,
    pub(crate) native_resumes: HashMap<String, String>,
    pub(crate) latest_attempts: HashMap<String, NativeTurnAttempt>,
    pub(crate) workspace_paths: HashMap<String, String>,
}

impl Store {
    pub(crate) fn load_operator_session_aux(&self) -> Result<OperatorSessionAux> {
        let mut routes = HashMap::<String, Vec<String>>::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT pubkey, channel_h FROM session_channels ORDER BY joined_at, channel_h",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (pubkey, channel_h) = row?;
                routes.entry(pubkey).or_default().push(channel_h);
            }
        }

        let mut handles = HashMap::<String, String>::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT pubkey, handle FROM handle_leases")?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (pubkey, handle) = row?;
                handles.insert(pubkey, handle);
            }
        }

        let mut native_resumes = HashMap::<String, String>::new();
        {
            let mut stmt = self
                .conn
                .prepare("SELECT pubkey, harness FROM session_locators WHERE locator_kind=?1")?;
            let rows = stmt.query_map([LOCATOR_NATIVE_RESUME], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (pubkey, harness) = row?;
                native_resumes.insert(pubkey, harness);
            }
        }

        let mut latest_attempts = HashMap::new();
        {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT {} FROM native_turn_attempts WHERE id IN (
                    SELECT (
                        SELECT id FROM native_turn_attempts
                        WHERE pubkey = sessions.pubkey
                          AND runtime_generation = sessions.runtime_generation
                          AND outcome != 'started'
                        ORDER BY id DESC LIMIT 1
                    ) FROM sessions
                )",
                native_turn_attempts::COLS
            ))?;
            let rows = stmt.query_map([], native_turn_attempts::row_to_attempt)?;
            for row in rows {
                let attempt = row?;
                latest_attempts.insert(attempt.pubkey.clone(), attempt);
            }
        }

        let workspace_paths = self
            .list_workspace_bindings()?
            .into_iter()
            .map(|binding| (binding.channel_h, binding.abs_path))
            .collect();

        Ok(OperatorSessionAux {
            routes,
            handles,
            native_resumes,
            latest_attempts,
            workspace_paths,
        })
    }
}
