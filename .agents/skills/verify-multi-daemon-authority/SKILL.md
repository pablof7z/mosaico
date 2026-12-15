---
name: verify-multi-daemon-authority
description: "Formally model-check Mosaico's multi-daemon shared-relay group authority invariants (no foreign admin eviction, wipe-state.db invariance, no deleted-group ghosting) with TLA+/TLC. Use whenever changing readiness, group_state, group_snapshot, group_projection, nostr_runtime group fetches, or group_records."
---

# Verify Multi-Daemon Group Authority (TLA+ / TLC)

## What this verifies

- **Property 1 (`NoForeignAdminEviction`):** When two daemons share a Croissant NIP-29 group, neither daemon's readiness reconciliation or local `state.db` state (`is_managed_channel` / `workspace_roots` / DB wipe) can ever revoke a relay-reported admin.
  - *Harm prevented:* Cross-daemon lockout (`blocked: unknown member`) and admin ping-pong (the `digdig 54505` incident).
- **Property 2 (`NoGhostAfterLiveFetch`):** When a group is deleted via `kind:9008` (where Croissant emits no tombstone), a live `fetch_group_events` call that receives an affirmative empty `EOSE` evicts stale `39000..=39002` records so the daemon's local view never retains a deleted ghost.
  - *Harm prevented:* `relay_group_snapshot` and `delete_channel` acting on stale deleted group records as fresh relay truth.
- **Bounds & assumptions:** Models 2 daemons (`d1`, `d2`) sharing 1 NIP-29 group with arbitrary interleavings of creation, peer admin grants, local `is_managed_channel` toggles, `state.db` wipes, partial vs. complete observation, reconciliation, `9008` deletion, and live relay fetch. Does not model network partition crypto, subgroup trees, or `kind:9002` metadata fields.

## Coverage & sync commit

- **Sync commit:** `cb30f246` (branch `audit/tier2-lifecycle-and-boundaries`, stacked on PR #866)
- **Prerequisite note:** `NoForeignAdminEviction` (`AllowExactRevocation = FALSE`) models the target additive-reconciliation contract delivered when PR #863 (removing `admins::Policy::Exact` in `src/fabric_provider/readiness/verify.rs` and `admins.rs`) is combined with PR #866. Prior to PR #863 merging, `readiness/verify.rs` corresponds to `--broken` (`AllowExactRevocation = TRUE`), which violates `NoForeignAdminEviction`.
- **Covered code:**
  - `src/fabric_provider/readiness.rs` (`ensure_channel_ready_inner`)
  - `src/fabric_provider/group_state.rs` (`group_snapshot`, `relay_group_snapshot`)
  - `src/group_snapshot.rs` (`GroupSnapshot::is_complete`, `ListedSubject::is_admin`)
  - `src/group_projection.rs` (`group_state_available`, `ProjectedGroup`)
  - `src/nostr_runtime/demands.rs` (`fetch_group_events`)
  - `src/daemon/server/group_records/root_names.rs` (`roots_needing_workspace_name`)

Move the sync commit forward only after confirming `formal/MultiDaemonGroupAuthority.tla` still accurately describes every covered function above.

## How to run

```bash
bash formal/verify.sh
```

To confirm the check still catches the `digdig 54505` `Policy::Exact` eviction bug:

```bash
bash formal/verify.sh --broken
```

Read every TLC result with the `/statechart` skill so counterexamples are rendered as shortest plain-English paths and passing runs as state diagrams.

## Interpreting failures

1. If `bash formal/verify.sh` fails after a code change, inspect the counterexample trace first:
   - If the counterexample corresponds to a real execution path in the Rust code, it is a **real bug** — fix the code, not the invariant.
   - If the code intentionally changed its state machine, update `formal/MultiDaemonGroupAuthority.tla` to match the real atomic steps and rerun.
2. Never weaken `NoForeignAdminEviction` or `NoGhostAfterLiveFetch` to make a failing check pass.
