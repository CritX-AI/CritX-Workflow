# Security policy

This policy covers Hephaestus 0.1.0, Workflow packages 0.2.x, and the `critx-review` library 0.1.x. Report security issues affecting lifecycle records, the review studio, the runner, the local dashboard, or their optional host interfaces.

## Report a vulnerability

[Report a vulnerability privately on GitHub](https://github.com/CritX-AI/CritX-Workflow/security/advisories/new); keep vulnerability details out of public issues and pull requests.

Include the Workflow package version and source revision, the ReGen revision you built against, the enabled features, the OS and architecture, the command and input that reproduce the defect, the observed and expected results, and the security impact. Use synthetic inputs and omit credentials, personal data, and private paths.

## What to report

- A validator, verifier, or review check that accepts modified, missing, or undeclared bytes.
- A file read or write outside the selected root, or an output written over an existing file.
- A review packet or generated page that executes supplied content, or a served packet that contacts an external host before the reader connects.
- Review assistance that discloses material the reader neither selected nor confirmed, or that alters an assessment.
- A native release, engine, or dashboard operation admitted with a wrong, stale, expired, or replayed decision, or repeated after an uncertain effect.
- Credentials or native coordinates appearing in logs, review packets, MCP output, or archives.

## Boundaries

The optional native products run under one cooperating local account; they provide no OCI sandbox, no defense against a hostile process under the same user ID, and no kernel-enforced resource quota. Each product guide states its profile limits beside the affected operation. A selected ACP agent runs as a trusted executable with its own process privileges, and a passing validator, proof, build, or workflow establishes no domain acceptance and authorizes no external action.

Document rendering is maintained in [ReGen](https://github.com/CritX-AI/ReGen) and supplied-evidence examination in [critx-cert](https://github.com/CritX-AI/CritX-CERT); report directly to the owning repository when clear, or report here otherwise.
