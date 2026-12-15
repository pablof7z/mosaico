# State schema and upgrades

`state.db` is daemon-owned local persistence. It is not a cache or replica of
Nostr. The complete decoded NIP-29 view is the sole authority for current groups,
profiles, statuses, events, messages, recipients, and reactions.

Schema upgrades do **not** run in-place SQLite migrations. After taking the
daemon startup lock and before serving requests, `state::schema` inspects
`PRAGMA user_version`. If the installed database version differs from
`SCHEMA_VERSION`, startup refuses to open the incompatible store and prompts the
operator to reset `state.db` (`confirm_reset_if_incompatible`). Because `state.db`
holds only host-local state and never owns relay truth, resetting it preserves
all shared relay channels, rosters, and history.

## Current schema: 29

Schema 29 drops the legacy `receipts` table and adds operational indexes
(`idx_inbox_delivered_at`, `idx_channel_resolution_intents_channel`, and
`idx_channel_readiness_attempts_created_at`).

Schema 28 adds `attempts` and `retry_at` to `event_claims`: a durable count of
failed attempts and the time a failed (`pending`) claim may be claimed again.
Existing pending rows get one attempt and `retry_at = updated_at + 30`, so each
stays due when it already was. Terminal failures use the `failed` state. See
`docs/daemon-design.md` "Claim retries".

Schema 27 adds `profile_retirements`. Each row is a reclaimed handle's
previous owner whose retirement profile (its kind:0 without the handle) the
relay has not yet acknowledged. Session start only records the row. A
dedicated loop publishes rows whose `due_at` has passed. Each failure
increments `attempts` and backs `due_at` off: 5 s, doubling, capped at 10
minutes. Rows clear only on acknowledgement, so the work survives reconnects
and restarts.

Schema 26 renames `session_coaching` to `session_notice`. The rename is a
one-way migration with no runtime alias or dual read.

Schema 25 gives the host-local arrival ledger its product-owned
`event_arrivals` name.

Schema 22 removes all relay-derived persistence:

- `relay_channels`, `relay_channel_members`, and
  `relay_channel_member_sets`;
- `relay_profiles`, `relay_status`, and `relay_status_sets`;
- `relay_events` and `relay_reactions`;
- `messages` and `message_recipients`.

Schema tests (`src/state/schema/tests.rs`) and `src/architecture_tests.rs`
enforce that those relay-derived tables remain absent from the DDL. Mosaico does
not rebuild them after startup. Relay views repopulate only from active Nostr runtime
SDK demands and disappear when the relay retracts them or their demand closes.

The migration preserves exactly two small satellites from the former event and
message tables:

| Table | Durable local fact | Explicitly does not store |
|---|---|---|
| `event_arrivals` | Event id plus host-local monotonically increasing arrival sequence | Event kind, author, tags, content, timestamp, sources, or replacement state |
| `message_attachments` | Event id plus verified directory containing downloaded files on this host | Message content, recipients, attachment tags, URLs, or relay metadata |

The arrival sequence is a local route fence. It lets automatic ambient context
distinguish events observed before and after a session joined without copying
the event. The attachment directory is a local filesystem binding joined onto
a view-owned message while that message is present.

The remaining tables are product-local authority:

| Class | Tables |
|---|---|
| Sessions and local identity | `sessions`, `session_notice`, `session_locators`, `session_signers`, `handle_leases`, `profile_retirements`, `mcp_actor_aliases` |
| Routes and reconciliation | `session_channels`, `session_standing`, `workspace_roots`, `channel_resolution_intents` |
| Delivery and execution | `inbox`, `event_claims`, `native_turn_attempts` |
| Operational evidence | `channel_readiness_attempts`, `receipts` |

`session_channels` stores durable local channel route affinity plus signed-time
and arrival-sequence join fences. `session_standing` stores last relay-confirmed
standing (`member` or `absent`) and cleanup epochs to drive crash-safe removal
compensation. Neither table is evidence of current relay membership; that comes
only from the current decoded group view.

The `inbox` is exact-recipient delivery state, not ambient history. Only an
observed message explicitly p-tagging a daemon-owned pubkey may create a pending
row. Publish acceptance alone creates no inbox work. The row remains claimable
when it predates registration or its route is later removed because local
delivery belongs to the exact identity, independently of ambient membership.

Completed and failed `event_claims` rows are retained as durable idempotency
tombstones for 7 days (`COMPLETED_LEDGER_RETENTION_SECS` in
`src/state/retention.rs`), after which retention pruning removes them. The
tombstone does not keep the relay event current or make it readable after Nostr
runtime view retracts it.

Runtime endpoint locators carry their owning generation. PTY supervisor
attachment epochs and exit reports fence late callbacks, while persisted idle
deadlines let restart reconciliation continue the same headless-idle policy.
Only explicit forget/revoke changes recovery to `revoked` and removes the local
signer, routes, and locators after process termination is confirmed.

Launch admission facts are immutable for a runtime generation. A later hook may
update `claimed_harness`, but cannot reclassify a launch-owned
`observed_harness`, `admitted_preset`, `admitted_transport`, or
`endpoint_provenance`. Delivery resolves the exact locator keyed by the stored
observed harness and admitted transport; it never rereads mutable agent or
preset configuration to rediscover a live runtime's transport.

## Migration history

These entries describe the source shape of older deployments. They are not
current read contracts.

- **Schema 28** added `event_claims.attempts` and `event_claims.retry_at`.
- **Schema 27** added `profile_retirements`.
- **Schema 26** renamed `session_coaching` to `session_notice`.
- **Schema 21** added `session_coaching`, a generation-scoped ledger of
  progressive notice claims already emitted.
- **Schema 24** replaced the historical launch-config admission field with the
  selected preset name. Harness and transport are independent admission facts.
- **Schema 23** admitted Pi's native RPC transport and locator.
- **Schema 20** removed the redundant historical `messages.direction` field.
- **Schema 19** added a verified attachment directory to the historical
  `messages` projection. Schema 22 moves only non-empty directories into
  `message_attachments` before dropping that projection.
- **Schema 18** replaced each session's single current-channel pointer with
  durable multi-channel routes and arrival-sequence join fences, simplified
  standing to `member` or `absent`, and added the then-current status
  projection.
- **Schema 17** moved host capability and workspace discovery into complete
  kind:0 profile snapshots. The historical profile cache is removed by schema
  22; current profile state is read from the decoded view.
- **Schema 16** removed transcript paths and the explicit-chat publication
  marker after transcript auto-publication was removed.
- **Schema 15** added cumulative working time to session lifecycle state.
- **Schema 14** added `native_turn_attempts`, the daemon-owned operational
  ledger for generation-fenced native RPC turns. Open attempts reconcile to
  `unknown_reconciled` after restart; uncertainty never causes turn replay.
- **Schema 13** added exact semantic transition clocks to local sessions and
  the then-current remote status projection. The remote projection is removed
  by schema 22.
- **Schema 12** added stable MCP actor aliases.
- **Schema 11** closed a one-time delivery-state gap for sessions migrated from
  the pre-lifecycle daemon.
- **Schema 10** introduced explicit runtime, presentation, work, recovery,
  lifecycle-epoch, attachment-epoch, idle-deadline, and terminal-stop state.

The schema-9-to-10 migration replaced the old `alive`/`working` booleans and
session-claim cleanup model with typed lifecycle and standing tables. It
preserved admission fields, kept ACP and app-server locator kinds distinct, and
initialized local standing from the evidence available in that source schema.

The schema-8-to-9 migration renamed `harness` to `observed_harness`, left
`claimed_harness` and `admitted_bundle` empty, and marked migrated rows with
`endpoint_provenance = 'migration'`. It inferred transport only from exact
locators and remained explicit about facts the old schema could not preserve.

The older schema-7 ownership handoff used an fsynced sidecar before superseded
tables were dropped. That historical migration mechanism is not a current read
or write path.
