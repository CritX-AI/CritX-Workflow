# CritX Workflow manual

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Engineers starting a project define requirements, choose a verification strategy and establish a baseline. Engineers joining an existing project need to find the baseline and decide which results still apply. Reviewers inspect delivered files and resolve findings. A domain owner judges the criteria reserved for them. A recipient may have only the package, its inventory and an offline copy of the manual.

## Product purpose

Help engineers plan the evidence they need before implementation and reassess it when a requirement, dependency or implementation changes. Readers should be able to use their own project to run a check, locate its inputs, interpret the result and prepare the originals for assessment. A tutorial checkout is optional.

## Operating context

The manual is a static ReGen site under `/workflow/` or a directory opened at `index.html`. Assume Git proficiency. Explain where Workflow uses history to distinguish the comparison revision from the governing policy. Standalone case inspection needs only the supplied workspace files. Give PowerShell and POSIX commands where syntax differs on the [documented targets](docs/content/en/pages/getting-started.md). State optional features and external prerequisites beside the operation. Keep local studio and dashboard sessions distinct from recorded demonstrations.

## Capabilities and constraints

- Select a profile by consequence. Routine edits need no authored plan. A required check that never ran remains unexamined.
- Follow a requirement from its original through selection, execution and review to the decision. Retain the identity of the examined bytes; a new revision may invalidate earlier evidence.
- Workflow produces records. CERT examines supplied records for a selected purpose without dispatching their producers. Neither a digest nor a rendered finding establishes independent judgment, domain acceptance or permission to publish.
- Use synthetic inputs for memory, custody and recovery examples. Keep credentials, private receipts, session histories and local configuration out of the manual.

## Evidence on hand

[First use](ci/first-use.py) checks the README and walkthrough in disposable checkouts. The [heading project](examples/reviewed-heading/) separates JSON validity from a wording judgment. [Engineering projects](examples/projects/) supply the scenarios and recorded artifacts. [The manual verifier](docs/README.md) checks installed bytes, original downloads and static references. Test interactions separately in a browser.

## Reading requirements

Keep commands selectable and technical terms discoverable. Readers must be able to reach the same explanation with a keyboard, on a phone, in print and without animation. Preserve exact downloads when adding summaries or interactive views. [Design and shared shell](DESIGN.md) describes the Hephaestus identity and the boundary with CERT.
