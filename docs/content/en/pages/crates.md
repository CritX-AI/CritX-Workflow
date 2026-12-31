+++
title = "Choose build features for your task"
description = "Select Cargo features for your operating system and target."
assurance = ["critx-workflow:G1", "critx-workflow:G30"]
template = "page.html"
slug = "crates"
nav = "crates"
+++

:::lead
Workflow's default build runs local checks, stages infrastructure, delegates work, opens Review Studio, folds context, and archives evidence without an external server. Select additional Cargo features for stdio MCP, database stores, enrolled local execution on Linux x86_64, or durable release rounds on Linux and macOS.
:::

1. Build `critx-workflow` with the feature flags required for your role (`--features mcp` in the example below) and query `capabilities` directly (`POSIX` or `PowerShell`). Expect `result.features.mcp` to report `true` and `result.unavailable` to list only unselected or platform-gated providers; if a compiled feature still reports an unavailable provider at runtime, check session flags (`--memory`, runner binaries, or state paths) before recompiling.

```sh
cargo build --locked -p critx-workflow --features mcp --bins
./target/debug/critx-workflow capabilities
```

```powershell
cargo build --locked -p critx-workflow --features mcp --bins
& .\target\debug\critx-workflow.exe capabilities
```

## Compare Cargo features across supported targets

The table below states compiled and runtime availability across the [supported build targets](/workflow/getting-started/#build-requirements); consult [`critx-runners` stage containment receipts](/workflow/evidence/) for per-target execution evidence.

| Capability | `critx-workflow` feature | Windows (`x64` / `ARM64`) | macOS (`ARM64`) | Linux `x86_64` |
| --- | --- | --- | --- | --- |
| Lifecycle (`work`, `run`, `decide`, `handoff`), [`infra`](/workflow/infrastructure/), [`delegate`](/workflow/agents/), `dash`, release train prep | `cli` | Default | Default | Default |
| Interactive [Review Studio](/workflow/change-review/) and ACP reader | `review` | Default | Default | Default |
| Subject file write-back and [Studio GSN editing](/workflow/change-review/#revise-an-assurance-argument) | `mutate` | Optional | Optional | Optional |
| Content-addressed [`.tar.zst` archiving and restore](/workflow/archive/) | `archive` | Default | Default | Default |
| [Agent host installer](/workflow/host-install/) (`claude-code`, `agy`) | `host` | Default | Default | Default |
| Unix process watcher and loopback PostgreSQL `host service` | `host` | Unavailable | Default (Unix) | Default (Unix) |
| Stdio MCP server (`critx-workflow-mcp`) | `mcp` | Optional | Optional | Optional |
| Pure-Rust message canonicalization and verification (`context portable`) | `lcm` | Default | Default | Default |
| Retained local context archive and curated memory (`context`, `memory`) | `lcm`, `memory` | Unavailable | Default (Unix) | Default (Unix) |
| `critx_context` and `critx_memory` over stdio MCP | `mcp,lcm` | Portable inspect only | Portable or native | Portable or native |
| Embedded `redb` or `SQLite` state backends | `redb-store`, `sqlite-store` | Default `redb`, optional `sqlite` | Default `redb`, optional `sqlite` | Default `redb`, optional `sqlite` |
| Loopback `PostgreSQL` [curated knowledge store](/workflow/context/#domain-lookup) | `pg-store` | Unavailable | Unavailable | Optional |
| Detached CMS / OpenPGP [artifact signing and verification](/workflow/archive/) | `artifact-signing` | Commands listed; Linux custody required | Commands listed; Linux custody required | Default (requires OpenSSL 3.5+ and pins) |
| Enrolled local file-ledger engine (`native`) and ReGen host bridge | `native`, `engine-bridge` | Unavailable | Unavailable | Optional |
| Enrolled SQLite / PostgreSQL extraction and import (`database`) | `native-database` | Unavailable | Unavailable | Optional |
| [Durable release rounds](/workflow/other-commands/#recover-a-round), owner answers, and dashboard inspection | `durable-release` | Unavailable | Optional | Optional |
| Renew reviewed Guidelines exports (`critx-guidelines-evidence`) | `guidelines-evidence` | Optional | Optional | Optional |

Linux ARM64 (`aarch64-unknown-linux-gnu`) supports the portable and Unix features, including `pg-store` and `durable-release`. The `native`, `engine-bridge`, and `native-database` providers require Linux x86_64.

On Linux or macOS, build both release commands with `cargo build --locked -p critx-workflow --features durable-release --bins`. Check that `critx-workflow capabilities` reports `result.features.release_tool` as `true`. The worker uses an [enrolled PostgreSQL history](/workflow/guides/DURABLE-RELEASE.md) and the `engine` feature of `critx-runners`. It runs independently of the curated knowledge store and the Podman executor.

:::details summary="Minimal library builds and companion binaries"

- Passing `--no-default-features` compiles `critx-workflow` as a pure Rust library without CLI argument parsers, embedded HTTP listeners, or native databases.
- Always build `critx-runners` alongside `critx-workflow` when dispatching local checks or [verifying cross-host packages](/workflow/package/).
- Documentation rendering (`render`) and live loopback preview (`dev`) live on the standalone `critx-regen` publisher crate rather than `critx-workflow` ([Generate offline manuals](/workflow/manuals/)).

:::
