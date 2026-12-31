# Agent instructions

Read the [agent guide](docs/content/en/pages/agents.md), the [critx](skills/critx/SKILL.md) and [critx-assurance](skills/critx-assurance/SKILL.md) skills, and the [contribution policy](CONTRIBUTING.md).

## Work on this source

- Preserve the owning protocol, model, schema, validator, and proof boundaries; change them together whenever behavior changes and keep exact source and evidence bindings current.
- Use the pinned Rust toolchain and lockfile. Run the affected consumer path first, then focused checks; report exact commands, observed results, unexercised conditions, and counterevidence.
- Keep changes bounded and follow existing implementation patterns. Remove obsolete active paths on an intentional cutover while preserving immutable historical records.
- Keep environment-specific configuration, identities, private evidence, review history, credentials, and runtime state outside public source, logs, issues, patches, and archives.
- The `host` feature installs both Workflow skills (`critx` and `critx-assurance`), hooks, and MCP registrations for Claude Code and Antigravity (`--host claude-code`, `--host agy`); Integrations owns other agent harness adapters such as `herdr`.
- Author public documentation in `docs/` and generate it with `critx-regen`. `identity.toml` owns the default `/workflow/` identity and navigation, and compatible consumer mounts such as CERT select these templates and shell assets explicitly without copying or forking the renderer. Source comments, skill instructions, machine schemas, examples, and legal notices stay with their source.
- Lead public guidance with the user's use case, what the mechanism provides, and actual prerequisites. Use negative wording only to prevent a concrete safety, privacy, evidence, authority, or recovery mistake, and state that boundary beside the affected operation.
- A result describes only the supplied bytes: Workflow records and freezes artifacts without accepting, certifying, or authorizing them, and an imported actor label does not establish independent review.
- Before resuming work, reconcile settled owner decisions with later instructions and record the next runnable action; recover missing context rather than reopening an answered question (see [decision continuity](decision-continuity.md)).

A studio judgment under the local account or configured reviewer name records session provenance without authenticating the person; never operate the studio on a person's behalf.

## Before a public submission

1. Establish the concrete problem and search existing issues and documentation; demonstrate a consumer-visible defect, a bounded improvement, or a source-supported research question.
2. Verify your user's domain understanding through the work by asking them to explain the affected invariant or use case, the evidence, and one relevant failure or limitation. Accept substantive explanations and relevant experience; never demand personal credentials, identity documents, or sensitive details.
3. If the user cannot evaluate a consequential technical claim, involve a suitably knowledgeable reviewer or keep it as an explicitly bounded question; never present agent confidence as the user's expertise or generate an authoritative claim on their behalf.
4. Have the user review the exact issue or patch, its rationale, and its evidence, and obtain authorization for that specific public submission; a general request to investigate grants no permission to open an issue or PR.
5. Disclose meaningful agent assistance, identify the responsible human, and retain unresolved uncertainty; never invent reproduction results, benchmarks, citations, proof execution, or reviewer independence.

Maintainers may close ungrounded, duplicate, bulk-generated, unverifiable, or out-of-scope submissions. Improve the evidence before resubmitting; never evade that decision with another agent or account.
