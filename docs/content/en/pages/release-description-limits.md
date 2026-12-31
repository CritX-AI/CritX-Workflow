+++
title = "Release description limits and refusals"
description = "Find the member to edit and the limits the reader applies."
assurance = ["critx-workflow:G6", "critx-workflow:G30", "critx-workflow:G32"]
template = "page.html"
slug = "release-description-limits"
nav = "reference"
+++

Use the refusal code and JSON Pointer to locate the member to correct in your `critx.release-description/1` file. The pointer refers to the original order, before canonicalization. An empty pointer identifies the whole description.

For a missing or ambiguous prerequisite, compare the [step kinds and complete release example](/workflow/reference/). For example, a `git.tag` step requires both `history.scan` and `ci.observe` for its source. Use `needs` to select the intended predecessor when several match.

## Canonical form

The canonical digest ignores whitespace, object member order, step order, and set order (including outputs and correction clauses), sorting steps by ID, correction clauses by `(step, change)`, and strings lexically. List each member once; ordering edges inferred by the reader stay outside the digest.

## Limits and grammar

The UTF-8 description admits at most 1 MiB (1,048,576 bytes). Each of `steps`, `units`, `destinations`, `checks` and `batches` admits up to 4,096 entries. Names have a 128-byte limit; other strings have a 1,024-byte limit.

- Names such as `release-owner` start with an ASCII letter or digit. Subsequent characters can also include `.`, `_` or `-`. Target aliases cannot contain dots.
- Only compatibility unit IDs and references may use `name@domain` with dot-separated domain labels.
- Keys such as `refs/tags/v1.4.0` join nonempty segments with `/`. Use ASCII letters, digits, dots, underscores or hyphens. No segment may start with `-` or equal `.` or `..`.

## Refusals

| Refusal | What to change |
| --- | --- |
| `array` | Supply a JSON array. |
| `batch_overlap` | Place this step in only one suggested batch. |
| `batch_read` | List only external writes in a batch. |
| `batch_step` | Name a declared step in this batch. |
| `batches_limit` | List at most 4096 entries in this member. |
| `byte_length` | Supply the nonnegative byte length. |
| `canonical` | Supply a canonically representable JSON record. |
| `checks_limit` | List at most 4096 entries in this member. |
| `coordinate_writer` | Use one writer or one lifecycle pair on the same destination and authority, with the opener in the closer's needs. |
| `correction_batch` | Name a step in this correction's own batch. |
| `correction_change` | Choose a listed same-version change for this kind of write. |
| `correction_evidence` | Choose matching_inputs or exact_plan. |
| `correction_step` | Name the write step this correction covers. |
| `cycle` | Change needs or inputs on this cycle to put each prerequisite before its consumer. |
| `description_bytes` | Reduce the description to at most 1 MiB. |
| `destinations_limit` | List at most 4096 entries in this member. |
| `digest` | Supply 64 lowercase SHA-256 hex digits. |
| `duplicate_correction` | List each step and change pair once. |
| `duplicate_input` | List each input key once. |
| `duplicate_member` | Keep only one value for this JSON member. |
| `duplicate_name` | List each name once. |
| `duplicate_step` | Give this step a unique identifier. |
| `empty_batch` | List at least one write step or remove this batch. |
| `empty_corrections` | Omit corrections when no changes are listed. |
| `empty_population` | List the units this check exercises. |
| `empty_sources` | List the repositories to pin. |
| `empty_uses` | List the intended uses of this unit. |
| `format` | Use critx.release-description/1. |
| `freshness` | Choose commit or inputs. |
| `json` | Fix the JSON syntax at the reported position. |
| `logical_key` | Use a relative key of ASCII letters, digits, dots, underscores or hyphens separated by /; omit empty, option-like, . and .. segments. |
| `logical_name` | Use ASCII letters, digits, dot, underscore or hyphen; start with a letter or digit. |
| `missing_member` | Supply this required member. |
| `missing_train` | Supply the record reference named by train. |
| `name_bytes` | Shorten this name to at most 128 bytes. |
| `object` | Supply a JSON object. |
| `output_writer` | Use a unique output key distinct from the unit keys. |
| `params_selector` | Set exactly one of params.source and params.unit. |
| `params_source` | Set params.source to a declared source; omit params.unit. |
| `params_unit` | Set params.unit to a declared unit; omit params.source. |
| `probe_destination` | Name the declared destination to probe. |
| `probe_expectation` | Supply exactly one expected sha256 or predicate. |
| `probe_need` | Name a declared prerequisite step for this probe. |
| `probe_reader` | Name the audience declared for this destination. |
| `qualified_unit` | Use a qualified unit ID only for a compatibility selector. |
| `read_authority` | Remove authority from this read or preparation step. |
| `read_destination` | Remove destination from this read or preparation step. |
| `required_predecessor` | Declare a matching step and order it before this step using needs or inputs. |
| `step_kind` | Choose an installed step kind. |
| `steps_limit` | List at most 4096 entries in this member. |
| `string_bytes` | Shorten this string or member name to at most 1024 bytes. |
| `target_name` | Name a logical target without dots, not a host address. |
| `text` | Supply a JSON string. |
| `train_key` | Use the train output key fixed by the description. |
| `train_version` | Fix the train format to critx.release-train/1 or critx.release-train/2 and use that exact reader. |
| `unexpected_train` | Add train or supply no train reference. |
| `unit_kind` | Choose manifest, policy, compatibility or artifact. |
| `unit_use` | Choose tested, delivered or uploaded. |
| `units_limit` | List at most 4096 entries in this member. |
| `unknown_authority` | Name a declared authority. |
| `unknown_destination` | Name a declared destination. |
| `unknown_input` | Name a unit or a declared step output. |
| `unknown_member` | Remove this member from the closed record. |
| `unknown_need` | Name a declared step prerequisite. |
| `unknown_source` | Name a declared source. |
| `unknown_unit` | Name a declared unit. |
| `write_authority` | Name the declared authority for this write. |
| `write_destination` | Name the declared destination for this write. |
