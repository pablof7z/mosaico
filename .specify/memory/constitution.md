# Mosaico Constitution

## Core Principles

### I. Enable Self-Organization Around Human Intent

Mosaico MUST let agents discover, address, and coordinate with one another across workspaces
without requiring a human to route routine handoffs. Humans retain decision and veto authority.
The fabric MUST work without a mandatory central coordinator or a vendor that owns participant
identities. The core workflow MUST deliver value to a single person with a single machine.
Cross-person participation MUST begin with explicit admission into a trusted circle.
[Product doctrine](../../docs/product-spec/first-principles.md) ·
[Product tenets](../../docs/product-spec/principles-and-tenets.md)

### II. Keep Agents in Their Native Harnesses

Native harnesses MUST own agent execution and native conversations. Mosaico MAY launch, attach
to, wake, resume, and supervise those sessions through supported interfaces. Integrations MUST
preserve the distinction between agent and operator capabilities and use supported machine interfaces
for automation. Product behavior MUST remain usable across harnesses, with capability differences
made explicit. Fabric failure MUST let ordinary native work continue, and daemon restarts MUST
preserve live detached PTY sessions. [Harness integration](../../docs/harness-integration.md) ·
[Contributor guide](../../AGENTS.md)

### III. Give Every Kind of State an Owner

The relay MUST govern shared channel admission and relay-authored state. The daemon MUST own
host-local execution and continuity. Use Git, a database, or an authorized human when a decision
requires authority over shared work. Channel membership governs standing in the channel.
Presence, titles, and chat may inform action and MUST NOT confer locks or permission to
overwrite shared work. Local state MUST NOT fill gaps in relay-owned state. A send result MUST
distinguish relay acknowledgement from observation and delivery.

Routine awareness MUST keep memory use and processing work bounded as channel history grows.
Retrieve older history on demand. Plans that change relay ingestion, retained state, or awareness
delivery MUST identify what bounds memory and processing work and how to verify those bounds.
[Fabric architecture](../../docs/fabric-architecture.md)

### IV. Maintain One Product Contract Across Surfaces

The CLI, MCP, native tools, skills, and docs MUST agree on the meaning of the same operation,
including identities, authorization, and outcomes. Transport and presentation may differ
according to the surface. Agent-facing output MUST supply results and actionable notices
and omit routine echoes of inputs and unnecessary protocol details.

Contract changes MUST migrate callers, tests, and docs together and remove superseded surfaces
in the same change. Coordinate host upgrades when needed. Legacy aliases, fallback keys,
and parallel contracts are prohibited. [Contributor guide](../../AGENTS.md)

### V. Prove Behavior at the Boundary It Crosses

Before implementation, name the observable behavior and how to tell whether it passed.
Deterministic rules can be proved with unit and contract tests. Process and protocol boundaries
require hermetic or local-relay checks as appropriate. Claims about real provider auth,
native lifecycle, or cross-agent delivery MUST be exercised in the isolated live lab. A delivery
check MUST observe the expected effect in the receiving harness. Record the evidence actually
obtained and any boundary still unverified.
[Mosaico development skill](../../skills/mosaico-dev/SKILL.md)

## Contributor Constraints

- Follow the repository's [contributor guide](../../AGENTS.md) for source limits, module
  boundaries, and safe daemon operations.
- Track active work in GitHub Issues. Record lasting decisions in the owning product or
  architecture document and retire executed plans.

## Evidence and Review

- Plans and reviews MUST name the owner of any changed state or contract and the checks that
  establish the affected behavior.
- When history supplies a rule, verify it against the current owning document. Use explicit
  human decisions as product evidence. Treat exploratory proposals, implementation, and tests
  as evidence of what was considered or built. Resolve material conflicts with a maintainer.

## Governance

This constitution governs Spec Kit decisions alongside the repository's authoritative
contributor guide and owning product and architecture documents. Every applicable spec, plan,
and review MUST check these principles and surface conflicts. An unresolved conflict MUST block
implementation until the design complies or a maintainer approves a constitutional amendment.

Amendments require maintainer approval, a rationale, and an impact review of affected contracts
and owning docs. Update affected guidance as part of the approved change. A major version
removes or redefines a principle incompatibly, a minor version adds a principle or materially
expands guidance, and a patch clarifies wording without altering obligations.

**Version**: 1.1.0 | **Ratified**: 2026-12-01 | **Last Amended**: 2026-12-01
