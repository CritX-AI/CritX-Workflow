# Workflow requirements

Use these identifiers to follow a decision (DD) to its implementing modules, or an acceptance criterion (AC) to its tests. `Implements:` marks module documentation. `Verifies:` marks a test, or a test target when the comment describes the whole file. A limit in parentheses applies to the whole list in that tag. The paths below name the Cargo package, integration test target and test function.

The numbers are stable, not consecutive. Strength is the **required** level from the CritX guidelines: V2 calls for examples. A test covers the case described, not all inputs, features or platforms. A criterion without a tagged check here is marked “Not traced in this repository”. For Markdown import, `ci/check_trace.py` maps each `AC-dd-n` to `REQ-ACdd-n`.

### DD-02 — Reviews of original bytes

Tagged modules: `critx-review`

Tagged suite: `critx-review::model`

A save records a new review revision alongside the original bytes. Findings, comments and judgements identify what was reviewed; accepting a finding does not edit the document. Review coverage compares judgements with units derived separately from the originals. Attribution identifies the origin of a judgement. For independent review credit, `decide` checks the admitted run evidence and records the credited acts and whether the required route was met. An actor name alone is not that evidence.

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-02-1 | Saving annotations shall preserve the subject unless an edit or proposal is explicitly applied with mutation enabled. | `critx-review::model::two_saves_are_immutable_and_bind_the_same_original` (model) checks two revisions with a cell comment, an accepted finding and the same subject. `critx-review::review_studio::session_through_http` (studio) accepts, comments and saves twice; with ACP the fixture proposes without editing, and with mutation enabled the saved subject includes the explicit edits. `critx-workflow::consumer_cli::lifecycle_on_a_disposable_checkout` (planned CLI saves) saves the same delivery twice with distinct review digests and unchanged chapter bytes. `critx-workflow::agents::unplanned_draft_studio_saves_annotations_separately_from_edits` (unplanned CLI studio) reopens a draft, accepts a finding, comments on a cell and requests a refinement. Applying the proposal and directly editing the cell each save a distinct subject revision; the opened file stays unchanged. | ![](assets/ranks/v2.svg) `V2` |
| AC-02-2 | A resolution that cites a fix shall use the before and after originals at the finding’s logical path. | `critx-review::model::edit_witness_checks_both_originals` (byte witness only) checks the replacement and rejects the delivery substituted for the baseline. `critx-review::model::multispan_apply_and_resolution_witnesses` (model) checks closure against replacements at the finding, not unrelated changes. Neither test invokes the examiner on a Git fix. | ![](assets/ranks/v2.svg) `V2` |
| AC-02-3 | Review coverage shall count only current judgements against the required units, including units missing from the saved review. | `critx-review::model::relocated_changed_and_ambiguous_quotes` (model) distinguishes an exact relocation from a stale or ambiguous quote. `critx-review::model::omitted_rendered_and_stale_units_are_unjudged` (model) reports an omitted unit, gives no credit for rendering, counts a current clean judgement and removes its credit on changed bytes. `critx-review::review_studio::field_handbook_through_http` (saved studio judgements) checks coverage against units derived again from each saved generation’s originals. | ![](assets/ranks/v2.svg) `V2` |
| AC-02-4 | Independent credit shall bind the judgement to its own admitted run and answer without clearing another origin’s blocking finding. | `critx-review::model::latest_current_per_origin_in_either_order` (attribution only) retains both origins. `critx-workflow::agents::route_package_clean_first` (clean answer first) and `critx-workflow::agents::route_package_finding_first` (blocking finding first) check the selected dispatch and the outstanding finding in both publication orders. `critx-review::model::closure_rejects_dangling_cyclic_and_nonclosing_links` (disposition links only) refuses resolution through a deferral. `critx-workflow::agents::admitted_delivery_preserves_published_remarks_and_ignores_claimed_closures` (outstanding finding) keeps the decision unfulfilled despite a claimed closure. These tests do not establish independent examination of an exported decision by CERT. | ![](assets/ranks/v2.svg) `V2` |

### Shared criterion — Original bytes in separate views

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-04-3 | Storage shall retain the original plan, run and decision from their selected views without confusing baseline and delivery at the same logical path; the foundation’s record covers validation of the selected run against delivery. | `critx-state::lifecycle::capture_keeps_original_lifecycle_bytes_and_separates_the_delivery_from_the_baseline` (storage and capture only) uses baseline A and delivery B, refuses the delivery view for the plan and run, and reads the listed originals after the store is closed. It does not judge the run. | ![](assets/ranks/v2.svg) `V2` |

### Shared criterion — Dispatch basis

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-01-3 | Dispatch shall use an approving critic verdict for the current plan, consumed before the build. | `critx-workflow::agents::ac_01_3_admitted_fixture_launcher_binds_critic_approval_and_delivery_judgement` (fixture verdicts and build basis; planning conflicts in `planning_freezes_only_locked_classes_and_bound_exceptions`) rejects a revise verdict and its relabelled copy, binds the fixture build to one of two approvals and rejects a later approval for that build. The [planning library test](../crates/critx-workflow/src/lifecycle/assessment/tests.rs) names both same-family conflicts despite inherited risk-only tailorings, and the work operation refuses dispatch on the frozen plan. Neither test runs `work mission plan.json` through the CLI. | ![](assets/ranks/v2.svg) `V2` |

### Shared criterion — Baseline and fixed delivery

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-01-4 | A decision shall bind its snapshot and compare the selected attempt’s outputs to delivery without substituting delivery for the baseline. | Not traced in this repository: the tag checker covers integration tests. The unit test `ac_01_4_fixed_input_supersedes_but_retains_divergent_attempts` uses synthetic receipts. It checks that a decision retains divergent attempts, credits the fixed input, and refuses another decision when baseline A is missing but the fixed delivery is still present. | ![](assets/ranks/v2.svg) `V2` |

### Checks shared across products

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-01-1 | A documentation-only quick change shall run its documentation checks without a plan or unrelated native checks. | Not traced in this repository: `ac_01_1_planless_documentation_does_not_dispatch_portable_cells` runs the CLI on a chapter fixture. A typo, an empty commit and a changed guide inventory each select only the two JSON checks; changing the bound policy commit then prevents a repeat run. It does not cover every document format. | ![](assets/ranks/v2.svg) `V2` |
| AC-01-5 | A combined release shall check the promoted set of products together and reject a decision or outgoing files belonging to a different set. | Not traced in this repository: `ac_01_5_ac_07_4_intact_candidate_requires_its_own_decision` prepares two intact fixture trains, rejects the unpromoted basis and tests substitution across the two. It does not run six product builds or measure deduplication. | ![](assets/ranks/v2.svg) `V2` |
| AC-07-4 | A recorded release effect shall bind the decision for the promoted revision, its checked train, and the inventory and argument at the planned keys. | Not traced in this repository: `ac_01_5_ac_07_4_intact_candidate_requires_its_own_decision` checks the owner-answer path with matching inputs and rejects another train’s basis and an inventory judged at a different key in the same snapshot. No external effect is performed. | ![](assets/ranks/v2.svg) `V2` |
| AC-09-1 | A host compatibility result shall not satisfy a required native release check. | Not traced in this repository: `ac_09_1_compatibility_receipt_cannot_support_a_release_cell` supplies an absent-host receipt. Assessment rejects it, empty evidence leaves cells unsupported, and preparation refuses the host case as a native suite. No plugin or host is started. | ![](assets/ranks/v2.svg) `V2` |
| AC-10-3 | Updating the guidelines after a chapter edit shall preserve justified member settings and distinguish changed inventory from changed policy. | Not traced in this repository: `ac_10_3_normative_digest_and_member_deviation_survive_a_chapter_edit` checks the changed inventory, stable policy digest, retained member lint and reported lint differences in a fixture workspace. It does not measure reuse of native checks or proofs. | ![](assets/ranks/v2.svg) `V2` |

### DD-06 — Read-only dashboard

Tagged modules: `critx-dash`, `critx-dash::durable`, `critx-state::lifecycle`

The state store captures listed records by digest. The dashboard serves their metadata and round histories on loopback without granting control over runs. Each durable publication captures a round at one journal sequence. A failed refresh can mark the last publication stale; it cannot turn an unavailable listing into a successful empty one.

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-06-1 | Current records shall be readable without a durable runtime. An unavailable listing shall differ from an empty listing, and a history link shall stay within its round. | `critx-state::lifecycle::capture_keeps_original_lifecycle_bytes_and_separates_the_delivery_from_the_baseline` (storage and capture only) returns only the listed originals. `critx-dash::publications::loopback_listener_has_no_control_routes` (current records without a durable runtime) serves the listed record over HTTP. `critx-dash::publications::unknown_is_not_an_empty_round_list` distinguishes “unknown” from “No active rounds”. `critx-dash::publications::captured_population_and_history_stay_scoped_across_refresh` separates two rounds sharing a plan and a cell. `critx-dash::live::changing_journal_preserves_the_old_page` checks the selected round’s history against an isolated PostgreSQL journal. | ![](assets/ranks/v2.svg) `V2` |
| AC-06-2 | A publication shall include deferred cells and keep its cursor and history at the captured sequence when the journal advances or the observer disconnects. | `critx-dash::publications::captured_population_and_history_stay_scoped_across_refresh` checks the deferred cell, distinct old and refreshed histories and the stale page. `critx-dash::live::changing_journal_preserves_the_old_page` appends an attempt at an unchanged head, checks both histories and makes the fixture table unavailable to check the last snapshot survives. The live test requires a disposable database schema. | ![](assets/ranks/v2.svg) `V2` |
| AC-06-3 | The dashboard shall expose no POST handler for engine actions or either reconciliation route, and requests to those paths shall not advance the journal. | `critx-dash::publications::loopback_listener_has_no_control_routes` gets HTTP 404 on all three paths with an in-memory observer. `critx-dash::live::changing_journal_preserves_the_old_page` (with the CLI fixture) posts to the printed URL and reads the same sequence afterward; this branch requires the product executable and fixture checkout as well as the database. | ![](assets/ranks/v2.svg) `V2` |

### DD-11 — Browser and package input boundaries

Tagged modules: `critx-workflow::preview`, `critx-workflow::package_archive`

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-11-1 | The preview shall reject duplicate provenance headers, foreign origins and cross-site requests and send same-origin resource and nosniff headers. | `critx-workflow::preview::checks_provenance_before_serving_files` sends raw requests to the CLI loopback listener and checks status, response headers and which requests receive file contents. | ![](assets/ranks/v2.svg) `V2` |
| AC-11-2 | Before extraction the release adapter shall accept only relative regular files and directories within 64 MiB compressed, 256 MiB decoded and 16,384 entries. | `critx-workflow::package_archive::rejects_special_entries_traversal_and_excess_input` checks entry kinds, paths, count and file size. The unit test `decoded_budget_includes_tar_padding_and_additional_members` checks the decoded ceiling with a reduced budget. | ![](assets/ranks/v2.svg) `V2` |

### DD-12 — Project verification routes

Tagged modules: `critx-runners::catalog`, `critx-workflow::project`

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-12-1 | Initialization shall preflight scaffold collisions, select language and domain settings, and bind an optional committed policy. | `critx-workflow::project::scaffolds_languages_and_preflights_every_collision` exercises four language selections, including a forced replacement. `critx-workflow::guidelines::init_selects_committed_guidelines_and_overlay_updates_only_the_lock` compares the lock and the recipe policy. | ![](assets/ranks/v2.svg) `V2` |
| AC-12-2 | Migration shall preserve build files, record detected support and missing steps, and stage a static analysis ratchet. | `critx-workflow::project::migration_preserves_build_and_names_missing_obligations` compares a mixed source tree before and after a V5 migration. `critx-workflow::project::migrated_baselines_resolve_by_key_and_verify_offline` supplies the lint context and test discovery to CERT. | ![](assets/ranks/v2.svg) `V2` |
| AC-12-3 | C, C++ and Rust verification steps shall select installed catalog drivers and declare a report reader for each required output. | `critx-runners::verifiers::installed_verifiers_select_bounded_commands_and_reports` loads each built-in driver, checks argument bounds, policy presence and report dialect, and refuses a custom selection. `critx-workflow::project::scaffolds_languages_and_preflights_every_collision`, `critx-workflow::project::migration_preserves_build_and_names_missing_obligations` and `critx-workflow::project::attaches_and_seals_current_originals_without_claiming_execution` decode all three modes and compare the selected catalog entries. `critx-workflow::project::cert_verifies_c_v5_proofs_with_separate_agreements` checks the three C proof routes against the CERT reader. | ![](assets/ranks/v2.svg) `V2` |

### DD-13 — External project state

Tagged modules: `critx-workflow::project`, `critx-workflow::workspace_overlay`

| ID | Shall | Acceptance | Strength |
| --- | --- | --- | --- |
| AC-13-1 | Workflow shall keep the subject read-only, place state and outputs under a disjoint overlay and refuse overlapping or linked destinations before writing through them. | `critx-workflow::overlay::graph_and_add_keep_subject_read_only` checks graph creation, annotations, overlay identity, overlap, escapes and refusal on incomplete evidence. `critx-workflow::overlay::overlay_keeps_case_work_and_handoff_off_the_subject` compares a read-only Git tree after attachment, GSN edits, work selection, handoff, graph building, a selected run and a refused run. `critx-workflow::overlay::bare_run_resolves_each_overlay_input` checks that an overlay configuration can select a profile that inherits from the read-only subject. `critx-workflow::add_loop::overlay_seals_subject_sources_and_external_graph` seals a complete ADD fixture and generates a policy using subject sources. | ![](assets/ranks/v2.svg) `V2` |
| AC-13-2 | Attachment shall bind the canonical subject and verify that it stayed unchanged. Recipe staging shall bind inputs and supplied outputs to an inventory without claiming execution. | `critx-workflow::project::attaches_and_seals_current_originals_without_claiming_execution` checks the root, originals, inventory, authority flags and mismatched inputs. `critx-workflow::project::mcp_cannot_redirect_the_operator_overlay` checks MCP scope. `critx-workflow::overlay::overlay_keeps_case_work_and_handoff_off_the_subject` checks the frozen requirements in the handoff. `critx-workflow::project::cert_verifies_c_v5_proofs_with_separate_agreements` stages both receipt roles and rejects duplicate selections. `critx-workflow::project::migrated_baselines_resolve_by_key_and_verify_offline` checks migration, overlay and subject precedence. `critx-workflow::project::expanded_inputs_report_the_recipe_budget_before_publication` checks refusal before publication. | ![](assets/ranks/v2.svg) `V2` |

### Shared criterion — Worktree ownership and incremental checks

Workflow separates authorized writes from affected checks. A plan binds the base, observed graph, architectural overlay and input manifest. Both ends of a move must belong to the same worker's write set. Shared finalizer paths stay read-only. `critx-workflow::repo_graph::plans_distinguish_all_four_tiers_and_hold_finalizers` exercises all four merge tiers, worker waves, the two endpoints and an empty comparison. A selected check needs original evidence for its exact inputs. No incremental result supplies release or domain authority.

**Verification strength:** ![](assets/ranks/v2.svg) `V2` — Example-tested.
