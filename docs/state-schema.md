# State schema

`state.db` is daemon-owned local persistence. It is not a cache or replica of
Nostr. The complete decoded NIP-29 view is the sole authority for current groups,
profiles, statuses, events, messages, recipients, and reactions.

## Current schema: 1

Mosaico maintains a single canonical SQLite schema (`PRAGMA user_version = 1`)
with no incremental migrations and no backwards compatibility.

When `Store::open` encounters an existing `state.db` whose `user_version` does
not match `1`, whose `sqlite_master` objects drift from the canonical v1 DDL
(including historical v1 databases, missing columns, or forbidden relay tables),
or whose database or sidecar files are unreadable or corrupted, it logs a
warning, deletes `state.db` along with its SQLite sidecars (`-wal`, `-shm`,
`-journal`), and recreates a fresh version-1 database. A matching, healthy
version-1 database opens in place and preserves its data.

## Local tables

Relay-owned projections (`relay_channels`, `relay_channel_members`,
`relay_channel_member_sets`, `relay_profiles`, `relay_status`,
`relay_status_sets`, `relay_events`, `relay_reactions`, `messages`, and
`message_recipients`) must never exist in SQLite. Relay views repopulate only
from active Nostr runtime SDK demands and disappear when the relay retracts them
or their demand closes.

Two small satellites bind host-local state to relay events without copying event
contents:

| Table | Durable local fact | Explicitly does not store |
|---|---|---|
| `event_arrivals` | Event id plus host-local monotonically increasing arrival sequence | Event kind, author, tags, content, timestamp, sources, or replacement state |
| `message_attachments` | Event id plus verified directory containing downloaded files on this host | Message content, recipients, attachment tags, URLs, or relay metadata |

The arrival sequence is a local route fence. It lets automatic ambient context
distinguish events observed before and after a session joined without copying
the event. Arrival rows are permanent idempotency tombstones: the relay may
continue projecting an old event indefinitely, so deleting its row would make
the next complete-view replay misclassify it as newly arrived and repeat local
effects. The attachment directory is a local filesystem binding joined onto a
view-owned message while that message is present.

The remaining tables are product-local authority:

| Class | Tables |
|---|---|
| Sessions and local identity | `sessions`, `session_notice`, `session_wakeups`, `session_locators`, `session_signers`, `handle_leases`, `profile_retirements`, `mcp_actor_aliases` |
| Routes and reconciliation | `session_channels`, `session_standing`, `workspace_roots`, `channel_resolution_intents` |
| Delivery and execution | `inbox`, `event_claims`, `native_turn_attempts` |
| Operational evidence | `channel_readiness_attempts` |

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
runtime view retracts it. `event_claims` also tracks `attempts` and `retry_at`
for durable claim retries (see `docs/daemon-design.md` "Claim retries").

`profile_retirements` tracks a reclaimed handle's previous owner whose
retirement profile (kind:0 without the handle) the relay has not yet
acknowledged, with exponential backoff until acknowledged.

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
