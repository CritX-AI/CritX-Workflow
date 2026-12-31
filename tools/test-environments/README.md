# Native test-environment setup wizards

These setup wizards inspect a Linux, macOS, or Windows host, reuse verified native toolchains where present, install missing pinned tool versions into a private root, and optionally configure SSH access or source checks. Run them from `tools/` in this Workflow checkout (alongside sibling `scripts/guarded-validation.py`) as an ordinary dedicated test account; never run Unix wizards under `sudo`. Setup prepares tools without scheduling tests or claiming verification passed.

## First run: discover and prepare local tools

| Host | Read-only inspection | Interactive setup |
| --- | --- | --- |
| macOS | `./test-environments/setup-macos.sh doctor` | `./test-environments/setup-macos.sh wizard` |
| Linux | `./test-environments/setup-linux.sh doctor` | `./test-environments/setup-linux.sh wizard` |
| Windows PowerShell | `.\test-environments\setup-windows.ps1 doctor` | `.\test-environments\setup-windows.ps1 wizard` |

The default scope covers **local tools** alone — no product checkout, SSH key, Remote Login, Windows VM, or firewall rule is needed. `doctor` prints the next action; `plan` and `--verbose` show full action impacts and human-scaled measurements (e.g., `16 KiB` for a 16,384-byte page). `doctor` and `plan` never acquire software or modify system, SSH, VM, firewall, or shell settings.

`wizard` discovers existing native candidates first. An **AVAILABLE** tool requires explicit confirmation before reuse is recorded; native SDK, package-manager, and SSH changes keep separate approvals, password prompts stay on the terminal, and declining all actions creates no root. Approved runs save private HTML/JSON reports and a reusable recipe under `<root>/reports/` and print an activation command for the current shell without editing shell startup files.

Default private roots are `$HOME/.local/share/critx-test-env` (Linux/macOS) and `%LOCALAPPDATA%\CritX\test-env` (Windows); override with `--root` (PowerShell `-Root`). Home directories, source ancestors, symlinked or group/world-writable ancestry, and unrecognized nonempty roots are refused. Diagnostic exit `0` means selected required scopes are ready and exit `2` means incomplete or refused; `apply` exit `0` means all approved actions completed while `setup_ready` reports overall readiness (an opened GUI installer remains pending).

### Reuse before installation

Discovery scans a bounded set of `PATH` entries and conventional locations (Cargo/rustup, mise, Homebrew, Windows Python/Node) with short version-probe timeouts and zero package installation or Cargo builds. Candidates must match the catalog's exact tool version and native architecture (Rust requires stdlib, Cargo, clippy, and rustfmt; an existing rustup version may differ). Translated architectures, source-tree binaries, and unsafe permissions are refused; mismatched versions are reported explicitly.

Approving reuse records executable/component paths and hashes without copying binaries or altering manager defaults, retaining an adopted Rust toolchain's `CARGO_HOME` and `RUSTUP_HOME` (with private `CARGO_TARGET_DIR` default). If an adopted binary changes later, resume blocks rather than silently replacing it; select a fresh `--root` to rebind. Pass `--managed-only` to skip reuse and request private provisioning in a fresh root.

## Bootstrap Python on a fresh machine

The wizard launches on any native Python `>= 3.11` (standard library only), while the pinned test runtime is Python `3.14.0`. If no launcher Python is found, interactive Unix `wizard` offers an explicitly confirmed `uv` + managed Python bootstrap (`doctor`/`plan` never do), or invoke bootstrap directly:

```sh
bash test-environments/setup-linux.sh --bootstrap-python
# macOS:
bash test-environments/setup-macos.sh --bootstrap-python
```

```powershell
.\test-environments\setup-windows.ps1 -BootstrapPython
```

Bootstrap permits only the pinned `uv` `0.13.8` archive (bound by URL, SHA-256, and length in `bootstrap-assets.tsv`, extracting only the executable without piping to a shell) and managed Python `3.14.0` without modifying startup files or requesting elevation. Keep bootstrap separate from `--profile` replay: bootstrap a launcher root first, then replay the recipe. Minimal Unix hosts require native `curl`, `tar`, SHA-256, and core utilities; on Windows, verify digests before unblocking a downloaded package rather than disabling execution policy globally.

## Pinned baseline and explicit automation

| Tool | Version | Scope |
| --- | --- | --- |
| `uv` | `0.13.8` | Reused or private Python distribution manager |
| Python | `3.14.0` | Reused or managed native test-script runtime |
| `rustup` | `1.29.3` | Private installer (or verified existing manager selecting pinned Rust) |
| Rust | `1.100.1` | Minimal native toolchain with `clippy` and `rustfmt` |
| `cargo-nextest` | `0.9.143` | Prebuilt native runner (no Cargo build during setup) |
| Node | `24.22.1` | Native binary for JS harnesses (no global npm packages) |

Artifacts target native `x86_64` or `ARM64` (`GNU` ABI on Linux). Java/reference engines, signing fixtures, live databases, browsers, and native production admission remain separate prerequisites.

For repeatable noninteractive runs, pass a saved `--profile` and approve each action ID explicitly (inspect IDs first with `plan` or `plan --remote-access`; there is no blanket yes, recipes never carry approvals, and any failed action halts execution):

```sh
bash test-environments/setup-linux.sh apply --profile /private/saved/profile.json \
  --approve uv --approve python --approve rust --approve nextest --approve node --approve activate \
  --report /private/new-run-report
```

Once all pinned tools are ready, source `activate.sh` (or dot-source `activate.ps1`) in the **current shell**. Always isolate `CARGO_TARGET_DIR` per test cell, and launch SDK-dependent Windows builds inside the native MSVC developer environment.

## Linux controller, remotes, and five-platform campaigns

Pass `--remote-access` with `--mac-host`, `--mac-user`, `--windows-host`, `--windows-user`, and optional `--windows-port` (or `--winboat-container` and `--winboat-storage` to emit an additive Compose proposal under the setup root without starting or altering the VM). Remote SSH probes are strictly opt-in:

```sh
bash test-environments/setup-linux.sh doctor --profile /private/profile.json \
  --mac-user runner --windows-user runner --check-remotes
```

Probes run one bounded noninteractive SSH check per target with strict host-key checking and disabled forwarding, multiplexing, `LocalCommand`, and ambient SSH aliases (`--ssh-identity-file` selects an explicit private key without reading its contents).

### Plan and run the five-platform campaign

Inspect suite selection without contacting hosts via `python3 -IB test-environments/orchestrate-x64-campaign.py --mode release --dry-run` (add `--mac-host HOST --mac-user USER --arm64-parallels` for macOS plus Parallels Linux/Windows ARM64 guests configured in `~/.local/share/critx-test/guests.json`). Specify keys and known-hosts with `--identity`, `--windows-identity`, `--mac-identity`, `--windows-known-hosts`, `--mac-known-hosts`, `--windows-host-key-alias`, and `--mac-host-key-alias`.

The controller validates every tracked `Cargo.lock` across the six repositories and bundles crates and sparse indexes into `inputs.tgz` (`--no-bundle-cargo-cache` skips bundling when workers already cache dependencies). Use `--container-arm64` for the ARM64 Linux Podman image, `--manage-winboat` to start/stop a stopped WinBoat container around the Windows `x64` pass, `--bootstrap-remote-runner` to rebuild mismatched remote runners, and `--fuzz-seconds N` to override fuzz budgets (10 s rehearsal / 3,600 s release, recorded in `campaign.json` and `summary.json`). On enrolled runs, the Linux controller verifies returned stage records and runs CERT over discovery and JUnit outputs before sealing.

<details>
<summary>Windows 11 guest, macOS runner account, and SSH key handoff details</summary>

### Windows 11 guest

Use a dedicated standard local account; the wizard never edits `administrators_authorized_keys`, creates passwords, or invokes UAC. Local probes check native architecture, workstation product type/build (ignoring the legacy "Windows 10" registry label), memory, and disk without WMI or admin rights, resolving `OWNER RIGHTS` ACEs to verified owners. Separate standard-account key installation from elevated source-scoped firewall/service actions (run elevated actions in the administrator's own root, never the standard user's root), and ensure `--ssh-source-cidr` matches the guest-observed post-NAT source address.

### macOS and dedicated runner account

Probes report OS/build, native vs. Rosetta CPU, RAM, `vm_stat` pages, and disk without mislabeling free pages as total available memory, and check Apple CLT/Xcode SDK separately from receipts (`xcode-select --install` opens Apple's UI for manual completion). To create a dedicated headless standard account (`critx-test`) beside your personal login from an administrator account:

```sh
bash test-environments/setup-macos-runner-account.sh            # Enter to confirm; sudo prompts once
bash test-environments/setup-macos-runner-account.sh check      # read-only status
```

Remove the controller key from your personal account afterward with `bash test-environments/setup-macos-runner-account.sh remove-personal-key`.

### Five-step SSH key handoff

Keep the private key on the Linux controller and transfer only the `.pub` file to the Mac:

1. On the controller, generate a keypair (or reuse an existing one): `./test-environments/setup-linux.sh apply --approve controller-key --remote-target mac` (`--key-no-passphrase` only for explicitly approved unattended creation).
2. Transfer only `controller_ed25519.pub` to the Mac and compare fingerprints.
3. On the Mac, install the key: `./test-environments/setup-macos.sh apply --approve macos-public-key --ssh-public-key-file "$HOME/Downloads/controller_ed25519.pub"` (or run `wizard --remote-access`).
4. Enable and restrict Remote Login via the separately approved `sudo systemsetup -setremotelogin on` action or **System Settings -> General -> Sharing -> Remote Login** (**Only these users**).
5. Verify the Mac host key fingerprint (`/usr/bin/ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub -E sha256`) and test over SSH (`ssh -o IdentitiesOnly=yes -o ForwardAgent=no -i "$KEY" MAC_USER@"$MAC_HOST"`), then run `./test-environments/setup-linux.sh doctor --check-remotes --remote-target mac --mac-user MAC_USER --mac-host "$MAC_HOST" --ssh-identity-file "$KEY"`. Never disable `StrictHostKeyChecking`.

</details>

## Product sources: optional and separate

This Workflow checkout alone suffices for tool installation. Pass `--sources-root /absolute/sources` to check local manifests and lockfiles without cloning or fetching:

```text
sources/
  regen/           Cargo.toml + Cargo.lock
  critx-workflow/  Cargo.toml + Cargo.lock
  critx-cert/      Cargo.toml + Cargo.lock
```

Building Workflow 0.2.0 from source also requires CritX Foundation and the sibling paths documented in [Resolve the locked dependencies](../../README.md#resolve-the-locked-dependencies); a passing source check alone does not guarantee offline Cargo resolution.

## Reports, resume, and verification boundary

Local tools, remote setup, and source checks report separate readiness counts in `critx.setup-observation/3` (`profile.json`, `catalog.json`, `report.json`, `index.html`), distinguishing `available` candidates from `ready` tools and `requested_actions_ready` from overall `setup_ready`. Recipes (`critx.test-environment/1`) are role-specific data files carrying neither secrets nor approvals; do not replay a Linux recipe on macOS.

Private tool roots store `/2` tool bindings (managed vs. external), `/1` or `/2` launcher identities, `/2` activation bindings, and immutable attempt records. Resume re-probes live state, skips ready actions, and halts on failure; inspect owned processes and attempt records before clearing a stale lock, and never overwrite unbound partial directories. Recreation reproduces pinned tool versions and verified first-stage vendor hashes rather than byte-identical OS images.

Exercise the isolated Python unit suite from `tools/`:

```sh
python3 -I -B -m unittest discover -s test-environments -p 'test_*.py' -v
```

These tests cover approvals, candidate filtering, drift checks, launcher/activation generation, reports, Mac fixtures, and key custody (invoking `ssh-keygen` only in temporary directories) without qualifying native Windows or macOS installations.
