+++
title = "Follow the records"
description = "Locate the original files and policy behind a delivery."
assurance = ["critx-workflow:G6", "critx-workflow:G28", "critx-workflow:G29", "critx-workflow:G33"]
template = "page.html"
slug = "reference"
nav = "reference"
+++

Use the [command index](/workflow/cli-and-mcp/#commands) to find an operation and its MCP tool. The [shared options](/workflow/cli-and-mcp/#shared-options) identify the workspace, state directory and exit codes.

To reconstruct a delivery, start with the record below and resolve its references in the [inventory for that revision](/workflow/handoff/#select). A file binding gives the logical `key`, `byte_len` and `sha256`. A record reference also specifies `format`.

| Task | Read | Compare |
| --- | --- | --- |
| Identify an attached subject | `critx.project-attachment/1` in the external `project.json` | The first use of an overlay binds the canonical subject root. Attachment adds the detected languages, build systems, domain and target strength. |
| Reconstruct a proposed verification | [`critx.verification-recipe/1`](/workflow/verification-routes/#stage) | Onboarding mode, tool arguments, input bindings, output readers and formal obligations. |
| Recover the agreed scope | `regen.requirement-set/1`, `critx.plan/1` | Property, owner, outputs and checks. |
| Establish approval for dispatch | `critx.critic-verdict/1` | Exact plan revision and critic run. |
| Identify a tool attempt | [`critx.run/1`](/workflow/evidence/) | Selection before launch, inputs, outputs and termination. |
| Locate a judgment | [`critx.review/1`](/workflow/change-review/) | Subject versions, units, attributed acts and open findings. |
| Investigate an unmet criterion | `critx.decision/1` | Snapshot, criterion status and reason. An examination in `support` can document an unsuccessful attempt. |
| Identify a tested combination | [Combined release train and assessment](/workflow/other-commands/) | Plan revision, six commits, resolved features and evidence for this cell. |
| Resume after an interruption | [Durable round handoff](/workflow/guides/DURABLE-HANDOFF.md) | Original instance, journal sequence, frozen inputs and observed evidence under `critx.inventory/1`. |
| Specify the delivery | `critx.release-description/1` | Logical sources, obligations, destinations, write batches and delivery probes. |
| Establish permission for an external effect | [Release authorization](term:release-authorization) | Owner’s instruction for these bytes, effect and destination. |

A decision snapshot includes every output of each supporting run. For a native stage, inspect the environment observation alongside the tool’s report. For a claim about a proof, [match the harness and bound](/workflow/reference/proofs/) to that revision.

[Foundation](https://github.com/CritX-AI/CritX-Foundation) owns record bindings, lifecycle codecs and review readers. Workflow’s `critx-review` saves revisions and provides the studio. [ReGen](https://github.com/CritX-AI/ReGen) imports requirement sets, and [CERT](https://critx.ai/cert/) documents what an examination covers.

## Project records and input limits

The [Foundation protocol](https://critx.ai/foundation/) defines recipe modes `greenfield`, `migrated` and `external_overlay`. A recipe allows up to 1 MiB, 256 steps, 128 arguments and 64 environment names per tool. Each step admits up to 1,024 input and recorded output bindings combined. Workflow uses 600-second test and analysis timeouts and 1,800-second model-checking and proof timeouts in generated recipes.

An `invalid_overlay` refusal means the selected directory is unsafe or already bound to another subject. Check both roots and the path in `project.json`. An `invalid_project` refusal identifies a setup or staging problem in the message. A `limit_exceeded` record names the observed value and ceiling for a project budget.

The Guidelines lock and the expanded recipe each have a 1 MiB limit. The project scan admits up to 65,536 entries with at most 64 levels and 4,096 bytes per relative path. It reads up to 64 KiB of selected source files for tool markers. Attachment compares paths, sizes, modification times and regular-file digests, including hidden files. Each original is limited to 256 MiB with a 4 GiB aggregate budget. Separate build outputs from inputs or select a smaller source tree if the inspection exceeds a limit.

Recipe staging uses matching source files, manifests and tool configuration when a step declares no inputs. Check the resulting keys against the actual build, including generated headers and test data. Workflow looks up each declared input and the Guidelines lock in `--from DIR` first, then in the overlay and finally in the subject. It preserves the relative key and checks the selected original against its binding. A symbolic link, an oversized file or a digest mismatch stops staging at that location.

Supply one original per declared output with `--report STEP_ID:ROLE=PATH`. Use `--report STEP_ID=PATH` for the sole output or the `proof` role. The earlier `proof_receipt` selector also identifies the proof in newly generated recipes. The CLI also accepts `--record-output`. Relative report paths select the overlay copy first, then the subject. An existing output directory, duplicate role selection, invalid binding or unsafe path causes refusal.

[Measurements](/workflow/verification-routes/#measurement) and [instrumentation comparisons](/workflow/verification-routes/#equivalence) use distinct revision 1 declarations, each at most 1 MiB. Both commands keep the declaration and inventory outside the list of originals. A measurement allows 1 to 128 channels and up to 256 unique requirement IDs per channel. A comparison allows up to 256 unique requirement IDs. The paired-trace reader accepts up to 4,096 stimulus IDs and 4 MiB per JSON Lines input. Staging checks the bindings and declaration. The examiner checks the stream contents.

The local preview accepts loopback origins on its bound port and refuses cross-site browser requests. Cargo package preparation checks up to 64 MiB of compressed data, 256 MiB of decoded tar data and 16,384 entries. Use relative paths for regular files and directories. Links, special entries and parent traversal cause refusal before extraction.

## Describe a release

Use a release description to specify what to build and check, where to deliver it and how to observe the result as a recipient. Keep source pins, operator bindings, results and authorization separate. The same description can identify the intended operations before those inputs exist.

| Format | What reads or writes it |
| --- | --- |
| `critx.release-description/1` | The Workflow library reads author intent; its digest covers the canonical description alone, excluding pins, approvals, and probe results. |
| `critx.release-train/1` | The combined-train command prepares and reads this six-source record. |
| `critx.release-train/2` | `train prepare` writes this format when the frozen plan binds a description selecting it; trains for other source sets can be prepared, while assessment and checking currently cover the six-source train. |
| `critx.release-authorization/2` | On an enrolled Linux or macOS release host with `durable-release`, `critx-workflow authorize ROUND` displays the sheet. Answering it records the owner’s selection in the round journal, bound to the fulfilled decision. A `/1` grant covers one effect. |

### Define the inputs and obligations

1. Name the repositories in `sources` and resolve them against a separate pins file. In `units`, select manifests, policies, compatibility units or artifacts. Give each unit its uses: tested, delivered or uploaded. Name a manifest unit after its Cargo package. Optional `bytes` binds a regular file by `key` (`{repo}/{path}`), `byte_len` and `sha256`; omit it for a directory.
2. If a guidelines policy applies, provide `policy.source`, its relative `path` and a `locks` map from participating consumers to their lock paths. Otherwise omit `policy`.
3. Map each `checks` ID to a registered `suite`, execution `target`, enabled `features` (`[]` for none), nonempty `units` and required `predicate`. Set `freshness` to `commit` for the exact revision or `inputs` for equal verifier inputs. These are obligations, not results.
4. For a combined output, declare `train`, for example `{"key":"selected/train.json","format":"critx.release-train/2"}`. This fixes the output key and reader rather than a future digest. Omit `train` for a single product.

### Order the work and specify delivery

A step’s `needs` names prerequisite step IDs. Its `inputs` names units or output keys. Selecting an output also orders its producer before the step. Preparation derives package order from locked dependencies. Path-only development dependencies are test edges, not upload prerequisites. Registry checksums come from the lock; a matching manifest name and version cannot identify an archive.

For each destination, `target` names an operator binding, `coordinate` names the relative key to change and `audience` identifies the intended readers. The operator binds authority roles outside the checkout. For each validation probe, set `reader` to the audience, not an executable. Supply prerequisite steps in `needs` and exactly one expected `sha256` or registered `predicate`.

Group writes by step ID in `batches`. Omit empty `corrections` or list distinct `{step, change}` pairs for writes in that batch. Version, destination and audience stay fixed. Within the same release attempt, `correction_evidence: matching_inputs` allows reuse of an examined result when verifier inputs match. `exact_plan` also requires the same plan identity. Neither transfers a verdict.

### Example: one product with three write batches

Atlas 1.4.0 uses `source` for the scanned branch push and `packages` for the checked tag, release, archives, checksums and crate. The `manual` batch deploys the guide before opening access. Follow `guide-readable` back to `open-guide` and its destination to see which audience must be able to read it.

```json
{
  "format": "critx.release-description/1",
  "id": "atlas",
  "version": "1.4.0",
  "sources": ["atlas"],
  "units": {
    "atlas-cli": {"repo":"atlas","kind":"manifest","path":"Cargo.toml","uses":["tested","delivered","uploaded"]},
    "guide": {"repo":"atlas","kind":"artifact","path":"docs","uses":["delivered"]}
  },
  "checks": {
    "cli-linux": {"suite":"cli","target":"x86_64-unknown-linux-gnu","features":[],"units":["atlas-cli"],"predicate":"tests-pass","freshness":"commit"}
  },
  "correction_evidence": "matching_inputs",
  "destinations": {
    "main": {"target":"git","coordinate":"refs/heads/main","audience":"public"},
    "tag": {"target":"git","coordinate":"refs/tags/v1.4.0","audience":"public"},
    "release": {"target":"releases","coordinate":"v1.4.0","audience":"public"},
    "linux.tar": {"target":"assets","coordinate":"v1.4.0/linux.tar","audience":"public"},
    "windows.zip": {"target":"assets","coordinate":"v1.4.0/windows.zip","audience":"public"},
    "macos.tar": {"target":"assets","coordinate":"v1.4.0/macos.tar","audience":"public"},
    "SHA256SUMS": {"target":"assets","coordinate":"v1.4.0/SHA256SUMS","audience":"public"},
    "packages": {"target":"registry","coordinate":"atlas-cli/1.4.0","audience":"public"},
    "guide-version": {"target":"worker","coordinate":"atlas-guide/version","audience":"public"},
    "guide-access": {"target":"worker","coordinate":"atlas-guide/access","audience":"public"}
  },
  "authorities": {
    "publisher": {"role":"release-owner"}
  },
  "steps": [
    {"id":"project","kind":"history.project","needs":[],"inputs":[],"outputs":["out/tree"],"params":{"source":"atlas"}},
    {"id":"scan","kind":"history.scan","needs":[],"inputs":["out/tree"],"outputs":["out/scanned"],"params":{"source":"atlas"}},
    {"id":"build","kind":"build","needs":["locks"],"inputs":["atlas-cli"],"outputs":["out/atlas.crate","out/linux.tar","out/windows.zip","out/macos.tar","out/SHA256SUMS"],"params":{"unit":"atlas-cli"}},
    {"id":"build-guide","kind":"build","needs":[],"inputs":["guide"],"outputs":["out/site"],"params":{"unit":"guide"}},
    {"id":"push","kind":"git.push","needs":[],"inputs":["out/scanned"],"outputs":[],"params":{"source":"atlas"},"destination":"main","authority":"publisher"},
    {"id":"jobs","kind":"ci.observe","needs":["push"],"inputs":[],"outputs":[],"params":{"source":"atlas"}},
    {"id":"tag","kind":"git.tag","needs":["jobs"],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"tag","authority":"publisher"},
    {"id":"release","kind":"github.release","needs":[],"inputs":[],"outputs":[],"params":{"source":"atlas"},"destination":"release","authority":"publisher"},
    {"id":"send-linux.tar","kind":"asset.upload","needs":[],"inputs":["out/linux.tar"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"linux.tar","authority":"publisher"},
    {"id":"send-windows.zip","kind":"asset.upload","needs":[],"inputs":["out/windows.zip"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"windows.zip","authority":"publisher"},
    {"id":"send-macos.tar","kind":"asset.upload","needs":[],"inputs":["out/macos.tar"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"macos.tar","authority":"publisher"},
    {"id":"send-SHA256SUMS","kind":"asset.upload","needs":[],"inputs":["out/SHA256SUMS"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"SHA256SUMS","authority":"publisher"},
    {"id":"send-cli","kind":"crate.upload","needs":[],"inputs":["out/atlas.crate"],"outputs":[],"params":{"unit":"atlas-cli"},"destination":"packages","authority":"publisher"},
    {"id":"deploy","kind":"worker.deploy","needs":["tag"],"inputs":["out/site"],"outputs":[],"params":{"unit":"guide"},"destination":"guide-version","authority":"publisher"},
    {"id":"open-guide","kind":"access.set","needs":[],"inputs":[],"outputs":[],"params":{"unit":"guide"},"destination":"guide-access","authority":"publisher"},
    {"id":"locks","kind":"lock.resolve","needs":[],"inputs":[],"outputs":[],"params":{"unit":"atlas-cli"}}
  ],
  "batches": {
    "source": {"steps":["push"],"corrections":[{"step":"push","change":"reviewed_forward_fix"}]},
    "packages": {"steps":["tag","release","send-linux.tar","send-windows.zip","send-macos.tar","send-SHA256SUMS","send-cli"],"corrections":[{"step":"tag","change":"tag_corrected_revision"},{"step":"send-cli","change":"rebuild_unpublished"}]},
    "manual": {"steps":["deploy","open-guide"]}
  },
  "validation": {
    "clean-install": {"needs":["send-cli"],"destination":"packages","reader":"public","predicate":"version-installs"},
    "guide-readable": {"needs":["open-guide"],"destination":"guide-access","reader":"public","predicate":"guide-links"}
  }
}
```

### Choose step kinds

**Requires before it** names steps that must exist. **After, if present** orders steps you choose to include: checking a commit already on the remote needs no push, and opening an existing guide needs no deployment. Two unit steps match on unit; otherwise they match on source, including the repository of a selected unit. Alternatives joined by “or” need one match, not all.

Use `needs` or `inputs` to choose a predecessor, directly or through other steps. If none is already ordered before the step, the reader records an edge for a sole unordered match. For a required kind with several matches, choose one explicitly. For an optional kind, only unordered matches are choices. Writes select `destination` and `authority`; reads select neither.

| Kind | What it does | Operation | Member of params | Requires before it | After, if present | Allowed correction change |
| --- | --- | --- | --- | --- | --- | --- |
| history.project | Prepare the Git history to expose from the pinned source. | read | source | None | None | None |
| history.scan | Inspect newly reachable history and outgoing content before exposure. | read | source | history.project | None | None |
| git.push | Send the scanned revision to a branch. | write | source | history.scan | repo.create | reviewed_forward_fix |
| git.tag | Set the release tag on the checked revision. | write | source | history.scan, ci.observe | None | tag_corrected_revision |
| history.replace | Replace the named refs with scanned history. | write | source | history.scan | None | None |
| ref.delete | Remove a named obsolete ref after checking distribution. | write | source | release.verify | None | None |
| repo.create | Create a repository in the selected account. | write | source | history.scan | None | None |
| visibility.set | Change who can see a repository or a unit's image. | write | source or unit | history.scan | repo.create, for a unit: image.push | None |
| build | Build the selected unit from projected source. | read | unit | history.project | None | None |
| ci.observe | Read hosted check results for the selected revision. | read | source | None | git.push or history.replace or ci.dispatch | None |
| ci.dispatch | Start a hosted workflow for the selected revision. | write | source | None | git.push or history.replace | None |
| transfer.create | Create an unpublished draft at the transfer coordinate. | write | source | None | None | None |
| transfer.upload | Upload one sealed file to the original transfer draft. | write | source | transfer.create | None | None |
| transfer.delete | Delete the draft by its creation receipt ID after its readers finish. | write | source | The opener in authored `needs` | None | None |
| hosted.release | Dispatch the release workflow for its listed publication steps. | write | source | git.tag | None | None |
| github.release | Create or publish the GitHub release for the tag. | write | source | git.tag | None | None |
| asset.upload | Attach a sealed file to the GitHub release. | write | unit | git.tag | github.release | rebuild_unpublished |
| image.push | Send the sealed image to its registry. | write | unit | git.tag | None | rebuild_unpublished |
| lock.resolve | Resolve the package's dependencies against its locked inputs. | read | unit | None | None | None |
| crate.upload | Send the sealed crate archive to its registry. | write | unit | git.tag, lock.resolve | None | rebuild_unpublished |
| worker.deploy | Deploy the prebuilt Worker and its site files. | write | unit | None | None | None |
| access.set | Change the access rule for the deployed site. | write | unit | None | worker.deploy | None |
| release.verify | Exercise delivery from a clean client as the intended reader. | read | unit | None | None | None |

### Repair a refused description

Every refusal names the failing member by JSON Pointer and states the required edit; see [Release description limits and refusals](/workflow/release-description-limits/) for the canonical form, size bounds, name grammar, and per-code repair table.

:::heading level=2 id=guidelines
Set or compare the project’s guidelines
:::

Use the [guidelines](https://github.com/CritX-AI/CritX-Guidelines) checkout you selected for the project. From an existing consumer root, compare its lock and lint settings without writing. In PowerShell or a POSIX shell:

```sh
critx-workflow guidelines update --from ../critx-guidelines --check
```

Compare `result.policy_sha256` and `result.inventory_sha256` with the lock. Read `result.lints` to distinguish a workspace comparison from a lock-only check. On a mismatch, inspect the sibling revision and reported changes.

To establish a new baseline or apply the selected revision, omit `--check`. The updater accepts a sibling or absolute path, reads regular files at the policy commit without following links inside the checkout and writes the lock last. Commit the lock with the project settings before [selecting work](/workflow/workflows/).

To bind local edits before committing them, use [the working-tree reader](/workflow/assurance-driven-development/#working-tree) and pass `--working-tree` for both update and check.

A chapter edit can change the inventory digest without changing the normative policy digest. Updating to that chapter’s commit still moves `commit`, so Workflow classifies the lock update as a policy change requiring a plan. An inventory-only edit stays presentation-only when both `commit` and `policy_sha256` remain fixed. An unchanged normative digest alone does not establish that an earlier test or proof covers the new delivery.

Because the MCP tool reads only beneath its attached root, place the policy checkout inside that root and pass its relative path for MCP, or use the CLI for a sibling checkout.

### Interpret the lint comparison

Without a root `Cargo.toml`, the command compares or writes only the lock and reports that lint settings were not checked. This includes projects with a workspace only in a subdirectory. To update that workspace as its own consumer, run the command there and keep its lock in that directory.

In a Cargo workspace, the updater checks the workspace lint table and every declared member while respecting `workspace.exclude`; a single crate needs `[workspace]`, the policy baseline in `[workspace.lints]`, and `[lints]` with `workspace = true` (a root package with no declared members is its own sole member). For a member-specific override, declare its Cargo `value` and a `reason` starting with an indexed justification class (such as `J-PLATFORM: ...`) under `[package.metadata.critx-guidelines.deviations.<group>.<lint>]`, recording both authority and revisit trigger.

A member without a library target may apply the policy's binary-only adjustments to its full copy of the lint tables without declaring a deviation, or retain workspace settings by inheritance or copy; each adjustment must lower an existing workspace level (`allow` < `warn` < `deny` < `forbid`) while keeping priority (zero if omitted) and all other lint properties equal to the workspace setting.

See the [glossary](/workflow/glossary/) for terms used in the records.
