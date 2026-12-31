+++
title = "Propose a change someone can test"
description = "Give maintainers a concrete use and an observable result."
assurance = ["critx-workflow:G15", "critx-workflow:G22"]
template = "page.html"
slug = "contributing"
nav = "contributing"
+++

Describe the task, the smallest input that reproduces the problem and the result a user should observe. Include the command, target, enabled features and actual result. For changes to review or evidence handling, identify the passage or check that would change a judgment and explain why. Use synthetic data without identities, credentials or private receipts.

## Check the documented procedure

1. Edit the page for the affected use case and [build the manual](/workflow/manuals/). Exercise the changed instructions on a disposable project.
2. For the README and getting-started walkthroughs, run `python3 ci/first-use.py` (`py -3 ci/first-use.py` on Windows) with Git and `jq` on `PATH`. Use `--list --platform windows` to inspect the PowerShell blocks without executing them.
3. Compare any discrepancy with the printed example. The runner checks each command’s exit status in the native shell. The dependency fetch must leave stdout empty. Selection, attempted stages and the decision must match the printed JSON apart from line endings. The runner supplies no studio judgment.

In Git, the runner clones the committed revision for each page. To exercise an uncommitted candidate, supply a clean source export without Git metadata. The runner gives each export a temporary Git history. Both paths fetch the locked packages and exercise the same walkthrough without sibling checkouts. Report the source and platform tested.

## Exercise native database changes

Before merging a native database change, run `workflow-native-database` from the checkout root on Linux x86_64 as a non-root user with the [locked dependencies resolved](/workflow/getting-started/), a C compiler, and `cargo-nextest` 0.9.143:

```sh
bash ci/workflow-native-database.sh
```

This script runs the SQLite fixture in the release profile, prints its memory margins, fails if the fixture is missing or skipped, and runs the remaining database unit tests with only `native-database` enabled.

## Choose the reporting channel

Report security defects through [GitHub private vulnerability reporting](https://github.com/CritX-AI/CritX-Workflow/security/advisories/new). Before any public submission, review the exact issue or patch and its evidence, disclose agent assistance and name the responsible human.
