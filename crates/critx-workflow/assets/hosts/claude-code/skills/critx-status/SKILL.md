---
name: critx-status
description: Show what the CritX suite installed in this project, which tools and MCP servers are registered, and the missions with their last validation results.
disable-model-invocation: true
allowed-tools: Bash({{critx-workflow}} host status *)
---

Report this status to the user as it stands. It describes files and recorded validation results; it is not acceptance of any mission.

!`{{critx-workflow}} host status --root {{root}}`
