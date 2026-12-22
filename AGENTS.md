# Repository Guidance

This is the authoritative contributor guide for the repository — for agents and humans equally. Everything here is enforced, not suggested. `CLAUDE.md` defers to this file.

## Always load `mosaico-dev`

Any agent working in this repository **must load the `mosaico-dev` skill at
session start** before implementing, testing, documenting, or operating
Mosaico. The skill lives at [`skills/mosaico-dev/SKILL.md`](skills/mosaico-dev/SKILL.md).

It is the default development context for this repo (contracts, tests,
containers, live labs, and related operator workflow). The separate `mosaico`
skill is for *participating* in a running fabric as an agent, not for
developing Mosaico itself.

## No Backwards Compatibility

This repository does **not** preserve backwards compatibility. Removed surfaces
must be removed completely: no hidden aliases, parser aliases, legacy flags,
old subcommands, fallback JSON keys, duplicate MCP/tool names, stale e2e
commands, compatibility wrappers, or docs that continue teaching the old form.

If you find backwards-compatibility behavior, kill it immediately in the same
change. If a requested change would require adding a compatibility shim, do not
add it; change the caller, script, doc, or owning layer to the current contract
instead. Compatibility is drift, and drift is a bug.

## Module Structure & Hygiene

- Split modules along **domain boundaries** — cohesive ownership and clear abstractions — never arbitrarily by line count. Do not impose artificial per-file LOC limits.
- Keep inline test suites in a nested test module (e.g., a `tests` submodule or `tests.rs`) when doing so keeps the implementation easier to read.
- Extracted module surfaces use **narrow visibility** (`pub(super)` or `pub(crate)`) rather than broad `pub` exposure. Only widen visibility when a consumer outside the module genuinely needs it.
- Integration-test helper files under `tests/` must live in a subdirectory and be loaded with explicit `#[path]` annotations, so they do not become standalone test crates.
- When a refactor formats Rust, revert formatting churn on files unrelated to the change so the diff stays scoped.

## Build and test

- Build with `tools/bazelw build //:mosaico` and test with `tools/bazelw test //...`.
- `rules_rust` is pinned to 0.75.0 and Rust to 1.99.1. Keep `Cargo.toml` and
  `Cargo.lock`; crate-universe reads the lockfile.
- Remove worktrees with `tools/worktree-rm <path>` so their Bazel output bases
  are expunged instead of orphaned.
- Do not add Cargo build, test, lint, formatting, install, or release commands.

## Planning discipline — GitHub queue, temporal files, no duplicate plans

This repository has exactly **one canonical tactical queue: GitHub Issues** (`gh issue list`). Every active violation, pending user decision, queued feature, post-v1 item, staged fix, and follow-up belongs in an open GitHub issue. Scattered notes, ad-hoc `TODO.md` / `NOTES.md` / `ROADMAP.md` / `PLAN-foo.md` files, parallel planning docs, and inline `// TODO:` annotations used as a substitute for tracking are **forbidden**.

Plans are not durable understanding and must not survive as reference documentation after they have been implemented, executed, or invalidated. When a plan completes, remove it or collapse it to the smallest live follow-up. Any lasting knowledge learned from the work belongs in durable documentation instead — `docs/product-spec/` for product doctrine, `docs/fabric-architecture*.md` and the design docs under `docs/` for architecture, and `docs/wiki/` for source-backed synthesis.

Rules — enforced strictly:

- **Do not create new top-level planning files.** No `PLAN.md`, `TODO.md`, `ROADMAP.md`, `NEXT.md`, or `STATUS.md` at the repo root or directly under `docs/`. New tactical detail belongs in a GitHub issue.
- **Do not duplicate state across files.** A violation or feature tracked in GitHub Issues is not also restated in a separate plan file. Single source of truth per fact.
- **GitHub search is the backlog view.** Use `gh issue list --state open` to see the queue; close or update the issue in the PR that touches it, and move lasting conclusions into durable docs.
- **A `// TODO:` comment is not a plan.** If it represents work to be done, it belongs in a GitHub issue. If it represents a known limitation or durable decision, it belongs in the architecture/design doc or wiki article that owns the concept.
- **Correct docs in place; do not layer superseding corrections.** When a doc is wrong, edit the authoritative document. Do not add an appendix or "revision" section whose job is to contradict the original while leaving the wrong text intact.
- **Never commit code reviews.** AI/codex review dumps and post-merge review notes must not be committed. Promote actionable findings into a GitHub issue or a durable doc, then discard the review.
- **Retire executed plans.** A plan that has been implemented is no longer a source of truth — close the issue or delete the temporal detail; preserve durable lessons in the doc that owns that concept.
- **When in doubt, fewer planning files.** The cost of a duplicate plan is divergence. If a new planning file feels necessary, justify why it cannot be a GitHub issue plus a durable doc.
- **Keep Spec Kit drafts local.** The shared setup and constitution live in `.specify/` and `.agents/skills/speckit-*/`. Use `specs/` as local working material. Put active work in GitHub Issues and lasting contracts in the owning docs.

> **Migration note.** The `Plans/` directory is empty and `M1.md` has been drained into `docs/daemon-design.md`, `docs/fabric-architecture.md`, and `docs/product-spec/`. Do not add new files under `Plans/` or new top-level plan docs; the canonical surfaces are GitHub Issues plus the durable docs.

## Daemon restart & deploy

A daemon restart (or binary swap) must **not** kill live agent/PTY sessions. The daemon and every detached PTY supervisor are the **same binary** (`mosaico`, re-invoked as `__pty-supervisor`), so killing by process name reaps the whole fleet.

- **Never kill the daemon by bare binary name.** A restart kills only the daemon process (`pkill -f 'mosaico daemon'`), never `pkill -x mosaico` / a process group / a cgroup. The daemon re-adopts the still-running supervisors on boot via `reconcile_sessions`.
- **systemd units must set `KillMode=process`** so stopping the unit signals only the main daemon PID, leaving the detached supervisors alive across the restart.
- `scripts/reset.sh` is a full **wipe** (deletes `state.db` and the sessions dir), so it deliberately reaps supervisors too — do not model a restart on it.

## Rule Enforcement Table

Inline exceptions for script-enforced checks go on the offending line as:
`correct-allow: <reason> (expires YYYY-MM-DD, approved @<human>)`.

| Rule | Enforced by |
|---|---|
| Acyclic module layering (`domain`, `fabric`, `state`, `session_host`, `daemon`, `cli`, etc.) | `src/architecture_tests.rs::production_module_layers_preserve_acyclic_boundaries` (`just test-unit`, CI) |
| Pi extension protocol constant matches Rust `PROTOCOL_VERSION_BASE` (single source of truth in `integrations/pi/daemon.ts`) | `integrations/pi/test/daemon-fixture.mjs` imports `PROTOCOL` from `daemon.ts`; `src/architecture_tests.rs::pi_extension_protocol_constant_matches_daemon_protocol_version` (`just test-unit`, CI) |
| Local SQLite state never overrides relay-reported group truth or blocks publish hot path | `src/architecture_tests.rs::state_authority_guards_prevent_local_db_from_overriding_relay_truth` (`just test-unit`, CI) |
| `docs/state-schema.md` matches `SCHEMA_VERSION` | `src/architecture_tests.rs::state_schema_doc_matches_code_schema_version` (`just test-unit`, CI) |
| Integration-test helpers live under subdirectories loaded via `#[path]` | `scripts/check_integration_helpers.sh` (`just structure-check`, CI) |
| Single hosted-open seam in `src/daemon/server/session_ops/launch/hosted.rs` | `scripts/check_hosted_open_seam.sh` (`just structure-check`, CI) |
| Working terminal sessions receive directed mentions through hooks. Inbox pastes wake idle sessions. | The inbox delivery path in `src/daemon/server/session_ops/delivery/` and `working_launch_session_receives_operator_kind9_through_hook` (`just test-local-nip29`, CI) |
| No temporal planning files (`PLAN*.md`, `TODO*.md`, `ROADMAP*.md`, `M[0-9]*.md`, `Plans/*`), committed reviews, or inline `// TODO:` in `src/` | `scripts/check_planning_hygiene.sh` (`just structure-check`, CI) |
| No Cargo build/test/lint/fmt/install commands in `justfile`, `scripts/`, `.github/workflows/`, or `skills/mosaico-dev/` | `scripts/check_no_cargo_commands.sh` (`just structure-check`, CI) |
| No bare-name daemon kills (`pkill -x mosaico`, `killall mosaico`); systemd units set `KillMode=process` | `scripts/check_daemon_restart_safety.sh` (`just structure-check`, CI) |
| No obsolete Nostr architecture vocabulary | `scripts/check_obsolete_nostr_architecture.sh` (`just vocabulary-check`, CI) |
| Rust formatting and Clippy lints | `just fmt-check` and `just lint` (CI + pre-commit hook) |
| Load `mosaico-dev`, no backwards compatibility, narrow visibility, domain-boundary module splits, keep Spec Kit drafts local | Judgment / code review |
