# Architecture Decision Records (ADRs)

ADRs capture significant **architecture and process decisions** — the context,
the options considered, the decision, and its consequences. They use a
[MADR](https://adr.github.io/madr/)-style format
([`TEMPLATE.md`](TEMPLATE.md)). ADRs are owned by the
[architect](../../.claude/agents/architect.md).

## Process

1. **Brainstorm first.** Lay out options and trade-offs; confirm constraints with
   the owner; never assume.
2. Copy [`TEMPLATE.md`](TEMPLATE.md) to `XXXX-<slug>.md` (next number).
3. Record context, options, decision, and consequences.
4. Owner reviews; land via the normal PR flow; update this index.
5. Decisions are immutable once accepted — to change one, write a new ADR that
   **supersedes** it (and mark the old one superseded).

## Index

| ADR | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | accepted |
| [0002](0002-in-repo-markdown-as-canonical-planning.md) | In-repo Markdown as canonical planning & tracking | accepted; superseded in part by ADR-0021 (planning and tracking moved to GitHub Issues) |
| [0003](0003-main-branch-protection-and-merge-model.md) | `main` branch protection & merge model | accepted |
| [0004](0004-conventional-commits-semver-and-releases.md) | Conventional Commits, SemVer & automated releases | accepted |
| [0005](0005-mandatory-tdd-and-security-gate.md) | Mandatory TDD & security gate | accepted |
| [0006](0006-post-pr-review-iteration-loop.md) | Post-PR review & CI iteration loop | accepted |
| [0007](0007-technology-stack-rust-clap.md) | Technology stack — Rust + clap | accepted |
| [0008](0008-core-deduplication-algorithm-and-semantics.md) | Core deduplication algorithm & semantics | accepted |
| [0009](0009-cross-platform-trash-and-recycle.md) | Cross-platform trash / recycle | accepted |
| [0010](0010-concurrency-and-memory-model.md) | Concurrency & memory model | accepted |
| [0011](0011-unit-of-work-cadence-and-planning-gate.md) | Unit-of-work cadence & planning gate | accepted |
| [0012](0012-documentation-ownership-and-placement.md) | Documentation ownership & placement | accepted |
| [0013](0013-prd-slice-delivery-cadence.md) | PRD-slice delivery cadence & in-progress review protocol | accepted |
| [0014](0014-project-license-gpl-3.0-only.md) | Project license — GPL-3.0-only | superseded by ADR-0020 |
| [0015](0015-release-publishing-tag-and-github-release.md) | Release publishing — tag + GitHub Release, no commit back to `main` | accepted |
| [0016](0016-ai-agent-automation-plugin.md) | AI-agent automation — Claude Code plugin (skill, command, operator agent) | accepted |
| [0017](0017-performance-instrumentation-tracing-spans.md) | Performance instrumentation — `tracing` spans + an opt-in `--timings` consumer | accepted |
| [0018](0018-durable-run-record-and-output-stream-routing.md) | Durable run record (`--output`) & output-stream routing | accepted |
| [0019](0019-report-paging.md) | Report paging — starting, positioning and waiting for the pager | rejected (2026-11-14; never implemented) |
| [0020](0020-relicense-mit-or-apache-2.0.md) | Relicense to MIT OR Apache-2.0 | accepted |
| [0021](0021-issue-based-planning-for-a-public-repository.md) | Issue-based planning for a public repository | accepted |
| [0022](0022-musl-and-arm-release-targets.md) | musl and ARM release targets | accepted |
| [0023](0023-test-coverage-floor-and-reporting.md) | Test coverage floor and reporting | accepted |
| [0024](0024-handle-based-removal-for-delete.md) | Handle-based removal for `--delete` | accepted |
| [0025](0025-bounded-descriptors-for-the-scan-walk.md) | Bounded file descriptors for the scan walk | accepted |
| [0026](0026-regenerate-license-notices-on-dependabot-prs.md) | Regenerate the license notices on Dependabot cargo PRs | accepted |

> The technology-stack and core design ADRs for PRD-0001 (0007–0010) have
> landed; ADR-0015 closes the release-mechanism question ADR-0004 left open.
>
> Status values: `proposed` → `accepted` → `superseded` → `deprecated`; a
> proposal that is turned down is `rejected` and kept as a record.
