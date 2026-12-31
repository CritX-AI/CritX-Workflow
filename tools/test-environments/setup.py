#!/usr/bin/env python3
"""Diagnose, configure and explicitly provision a private native test environment."""
from __future__ import annotations

import argparse
from dataclasses import asdict
from datetime import datetime, timezone
import html
import importlib
import json
import os
from pathlib import Path
import shlex
import sys
import stat
sys.dont_write_bytecode = True
import time
import uuid

# -I launchers deliberately omit the script directory from import search.
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from environment_core import (Context, Probe, SetupError, Step, absolute, check_path, default_profile,
                              private_directory, public_key, sha256, strict_json, system_name,
                              terminal_text, validate_profile, write_private_file)
import environment_tools as tools
import activation

GROUPS = (("local", "Local tools"), ("remote", "Remote access"), ("sources", "Product sources"))
TOOL_ACTIONS = ("uv", "python", "rust", "nextest", "node", "activate")
SOURCE_LAYOUTS = (
    ("regen", "critx-workflow", "critx-cert"),
)


def arguments(argv=None):
    system = system_name()
    parser = argparse.ArgumentParser(description="Set up local native tools first; remote access and product sources are separate optional steps.", allow_abbrev=False)
    parser.add_argument("mode", nargs="?", choices=("doctor", "plan", "wizard", "apply"), default="wizard")
    parser.add_argument("--doctor", action="store_true", help="Read-only diagnostics, equivalent to doctor")
    parser.add_argument("--profile", type=Path, help="Previously exported closed JSON recipe; never grants approval")
    parser.add_argument("--root", help="Dedicated absolute private tool root")
    parser.add_argument("--managed-only", action="store_true", help="Skip discovery and provision an isolated toolset; use a fresh root instead of replacing adopted tools")
    parser.add_argument("--role", choices=("orchestrator", "windows-runner", "macos-runner"), help=argparse.SUPPRESS)
    parser.add_argument("--sources-root", help="Optionally check existing product checkouts; not needed to install tools")
    parser.add_argument("--ssh-public-key-file", type=Path, help="Explicit public key only; private keys are refused")
    parser.add_argument("--ssh-source-cidr", help="Restricted source CIDR for Windows SSH firewall" if system == "windows" else argparse.SUPPRESS)
    parser.add_argument("--mac-user", help="Mac login account" if system != "windows" else argparse.SUPPRESS)
    parser.add_argument("--mac-host", help="Mac endpoint for the Linux controller" if system == "linux" else argparse.SUPPRESS)
    for endpoint in ("mac", "windows"):
        parser.add_argument(f"--{endpoint}-host-key-alias", help="Enrolled SSH host key name" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--windows-user", help="Windows login account" if system != "macos" else argparse.SUPPRESS)
    parser.add_argument("--windows-host", help="Windows endpoint for the Linux controller" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--winboat-container", help="Optional VM container name" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--winboat-storage", help="Existing VM storage directory" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--windows-port", type=int, help="Windows SSH port" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--remote-access", action="store_true", help="Include optional controller/runner SSH setup; never enables it without approval")
    parser.add_argument("--key-no-passphrase", action="store_true", help="Explicitly allow an unencrypted new controller key" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--ssh-identity-file", type=Path, help="Existing controller private identity to use explicitly; never copied or read by the wizard" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--remote-target", choices=("mac", "windows", "both"), help="Select which runner the Linux controller configures/checks" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--verbose", action="store_true", help="Show complete check details, metrics and action impacts")
    parser.add_argument("--check-remotes", action="store_true", help="Opt into strict noninteractive read-only SSH probes" if system == "linux" else argparse.SUPPRESS)
    parser.add_argument("--approve", action="append", default=[], metavar="ACTION", help="Current explicit approval for one action ID; repeat for a bounded unattended apply")
    parser.add_argument("--report", type=Path, metavar="NEW_DIRECTORY", help="Explicitly export recipe, JSON observations and HTML; never overwrite an existing directory")
    parser.add_argument("--json", action="store_true", help="Emit final observations as JSON; diagnostics use stderr")
    args = parser.parse_args(argv)
    if args.doctor:
        if args.mode not in ("wizard", "doctor"):
            parser.error("--doctor conflicts with the selected mode")
        args.mode = "doctor"
    if args.approve and args.mode != "apply":
        parser.error("--approve is only valid with apply")
    if args.mode == "apply" and not args.approve:
        parser.error("apply needs explicit --approve ACTION entries; there is no blanket yes")
    if system != "windows" and args.ssh_source_cidr is not None:
        parser.error("--ssh-source-cidr configures a Windows firewall only; it is not a macOS SSH restriction")
    if system != "linux" and (args.check_remotes or args.key_no_passphrase or args.ssh_identity_file is not None or args.remote_target is not None):
        parser.error("Remote-target checks and controller private-key options belong on the Linux controller")
    if system == "macos" and any(getattr(args, name) is not None for name in ("windows_user", "windows_host", "windows_port")):
        parser.error("Windows connection settings do not apply to this Mac")
    if args.key_no_passphrase and (args.mode not in ("wizard", "apply") or (args.mode == "apply" and "controller-key" not in args.approve)):
        parser.error("--key-no-passphrase requires wizard or apply --approve controller-key; recipes never grant this permission")
    if args.mode == "wizard" and not sys.stdin.isatty():
        parser.error("Interactive wizard needs a terminal; use doctor/plan or explicit apply approvals")
    return args


def discover_defaults(value, explicit=()):
    """Observe existing selections; never turn discovery into execution approval."""
    origins = {}
    if not value["sources_root"] and "sources_root" not in explicit:
        seen = set()
        layouts = SOURCE_LAYOUTS
        for start in (HERE, Path.cwd().resolve()):
            for root in (start, *start.parents):
                if root in seen:
                    continue
                seen.add(root)
                if any(all((root / name / "Cargo.toml").is_file() for name in layout) for layout in layouts):
                    value["sources_root"] = str(root)
                    origins["sources_root"] = "Existing product checkout layout (separate from tool installation)"
                    break
            if value["sources_root"]:
                break
    ctx = Context(value)
    if ctx.system == "linux":
        if value["mac_host"] and not value["mac_user"] and "mac_user" not in explicit:
            result = ctx.run(["ssh", "-G", "-F", "/dev/null", value["mac_host"]], timeout=10)
            users = [line[5:] for line in result.stdout.splitlines() if line.startswith("user ")]
            if result.returncode == 0 and len(users) == 1:
                candidate = dict(value, mac_user=users[0])
                try:
                    validate_profile(candidate)
                except SetupError:
                    pass
                else:
                    value["mac_user"] = users[0]
                    origins["mac_user"] = "Effective isolated OpenSSH client default; remote account/authentication UNVERIFIED"
    else:
        import getpass
        field = "windows_user" if ctx.system == "windows" else "mac_user"
        if not value[field] and field not in explicit:
            candidate = dict(value, **{field: getpass.getuser()})
            try:
                validate_profile(candidate)
            except SetupError:
                pass
            else:
                value[field] = candidate[field]
                origins[field] = "Current local login; native privilege checks still apply"
    return value, origins


def load_profile(args):
    if args.profile and args.profile.stat().st_size > 1024 * 1024:
        raise SetupError("Recipe exceeds 1 MiB")
    value = strict_json(args.profile.read_bytes()) if args.profile else default_profile()
    value = validate_profile(value)
    for name in ("root", "sources_root", "ssh_source_cidr", "mac_user", "mac_host", "windows_user", "windows_host", "windows_port", "winboat_container", "winboat_storage", "role"):
        override = getattr(args, name)
        if override is not None:
            value[name] = override
    if args.ssh_public_key_file:
        if args.ssh_public_key_file.stat().st_size > 16384:
            raise SetupError("Public key file exceeds its bound")
        value["ssh_public_key"] = public_key(args.ssh_public_key_file.read_text(encoding="utf-8").strip())
        if not value["ssh_public_key"]:
            raise SetupError("Selected public-key file is empty; omit it for local tool setup")
    args.discovered = {}
    if not args.profile:
        explicit = {name for name in ("sources_root", "mac_user", "windows_user", "windows_port") if getattr(args, name) is not None}
        value, args.discovered = discover_defaults(value, explicit)
    return validate_profile(value)


def configure(value, *, remote_access=False):
    """Ask for SSH inputs only when the user selected that workflow."""
    if not remote_access:
        return value
    role = value["role"]
    if role == "orchestrator":
        print("\nController keys are created here; transfer only the .pub file to each runner.")
        print("Use --mac-user / --windows-user for the actual remote logins, not an assumed local username.")
        return value
    account_key = "windows_user" if role == "windows-runner" else "mac_user"
    if not value[account_key]:
        entered = input("This machine's current test account (Enter to leave unchanged): ").strip()
        if entered:
            candidate = dict(value, **{account_key: entered})
            value = validate_profile(candidate)
    if role == "windows-runner" and not value["ssh_source_cidr"]:
        while True:
            entered = input("Controller source CIDR as seen by Windows after NAT (Enter to skip firewall setup): ").strip()
            if not entered:
                break
            try:
                value = validate_profile(dict(value, ssh_source_cidr=entered))
                break
            except SetupError as error:
                print("Not selected: " + terminal_text(error) + ". Try again or press Enter to skip.")
    if not value["ssh_public_key"]:
        print("\nFor inbound SSH, use the Linux controller's public key. Do not create a private key on this runner for that connection.")
        controller_command = ["bash", "test-environments/setup-linux.sh", "apply", "--approve", "controller-key",
                              "--remote-target", "mac" if role == "macos-runner" else "windows"]
        if value[account_key]:
            controller_command += ["--mac-user" if role == "macos-runner" else "--windows-user", value[account_key]]
        print("On the controller: " + shlex.join(controller_command))
        print("Copy only its printed .pub file here. Keep its private key on the controller.")
        while True:
            entered = input("Controller .pub file path or public-key line (Enter to set up SSH later): ").strip()
            if not entered:
                print("SSH key setup skipped; local tools can still be installed.")
                break
            try:
                if entered.startswith(("ssh-", "ecdsa-")):
                    key = public_key(entered)
                else:
                    path = Path(entered).expanduser()
                    if path.stat().st_size > 16384:
                        raise SetupError("Public key file exceeds 16 KiB")
                    key = public_key(path.read_text(encoding="utf-8").strip())
                if not key:
                    raise SetupError("Public key is empty")
                value["ssh_public_key"] = key
                break
            except (OSError, UnicodeError):
                print("Cannot read that public-key file. Select a readable .pub file, paste one public-key line, or press Enter to skip. Never paste a private key.")
            except SetupError as error:
                print("Public key not selected: " + terminal_text(error) + ". Try again or press Enter to skip.")
    return validate_profile(value)


def prepare_root(ctx):
    try:
        source = absolute(ctx.profile["sources_root"]).resolve(strict=False) if ctx.profile["sources_root"] else None
    except (OSError, RuntimeError) as error:
        raise SetupError("Cannot resolve the declared source directory; fix its path or defer source checks") from error
    if ctx.root == Path.home() or ctx.root == Path(ctx.root.anchor) or ctx.here.is_relative_to(ctx.root) or ctx.root.is_relative_to(ctx.here.parent) or (source and ctx.root.is_relative_to(source)):
        raise SetupError("Select a dedicated tool directory, not home, a filesystem root or source ancestor")
    marker = ctx.root / ".critx-test-environment.json"
    expected = {"format": "critx.setup-root/1", "role": ctx.profile["role"]}
    if marker.exists():
        check_path(marker)
        if strict_json(marker.read_bytes()) != expected:
            raise SetupError("Existing root belongs to a different setup role/format")
    elif ctx.root.exists() and any(ctx.root.iterdir()):
        if not tools.selected(ctx, "uv"):
            raise SetupError("Nonempty unrecognized root refused; select a new dedicated directory")
        allowed = {"bin", "python", "cache", "bootstrap", "bootstrap-receipt.json", "launcher.tsv"}
        if any(p.name not in allowed for p in ctx.root.iterdir()):
            raise SetupError("Bootstrapped root contains unrelated entries; inspect before adoption")
    private_directory(ctx.root)
    if ctx.system == "windows":
        # Default LocalAppData inherits the account ACL. Refuse broader custom roots rather than rewriting their ACLs.
        result = ctx.ps("""
$p = $env:CRITX_SETUP_PARAMS | ConvertFrom-Json
$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$acl = Get-Acl -LiteralPath $p.root
$owner = $acl.GetOwner([Security.Principal.SecurityIdentifier]).Value
if ($owner -ne $me) { throw 'Tool root is not owned by this account' }
foreach ($rule in $acl.Access) {
  $sid = $rule.IdentityReference.Translate([Security.Principal.SecurityIdentifier]).Value
  if ($sid -eq 'S-1-3-4') { $sid = $owner }
  if ($rule.AccessControlType -eq 'Allow' -and $sid -notin @($me,'S-1-5-18','S-1-5-32-544')) { throw 'Tool root grants access to another principal' }
}
'private'
""")
        if result.returncode or result.stdout.strip() != "private":
            raise SetupError("Windows tool-root ACL is not private to the current account/SYSTEM/Administrators; inspect it before setup")
    if not marker.exists():
        write_private_file(marker, json.dumps(expected) + "\n")


def sources(ctx):
    if not ctx.profile["sources_root"]:
        return Probe("missing", "Product sources are optional for tool setup. Later use --sources-root with existing authorized checkouts; see README.md, Product sources.")
    root = absolute(ctx.profile["sources_root"])
    layout = next((layout for layout in SOURCE_LAYOUTS if all((root / name / "Cargo.toml").is_file() for name in layout)), None)
    if layout is None:
        return Probe("missing", "No complete product checkout layout found. Put regen, critx-workflow and critx-cert side by side. Tools can be installed without these repositories.", {"accepted_layouts": SOURCE_LAYOUTS})
    required = tuple(str(Path(name) / file) for name in layout for file in ("Cargo.toml", "Cargo.lock"))
    missing = [path for path in required if not (root / path).is_file()]
    if missing:
        return Probe("missing", "Source manifests exist, but required Cargo.lock files are missing; finish those checkouts.", {"missing": missing})
    pins = {path: {"bytes": (root / path).stat().st_size, "sha256": sha256(root / path)} for path in required}
    return Probe("ready", "Three product manifests and lockfiles found; full source/fixture closure has not been checked.", {"source_root": str(root), "observed_files": pins})


def probe_step(ctx, step):
    started = time.monotonic()
    try:
        result = step.probe(ctx)
    except (SetupError, OSError, ValueError, TypeError, KeyError) as error:
        result = Probe("blocked", terminal_text(str(error)))
    return {"id": step.key, "label": step.label, "required": step.required, "group": step.group,
            "dependencies": [] if result.status == "available" else list(step.dependencies), "action_available": step.apply is not None,
            "impact": result.proposal or step.impact, **asdict(result), "seconds": round(time.monotonic() - started, 3)}


def format_bytes(value):
    for unit in ("B", "KiB", "MiB", "GiB", "TiB"):
        if abs(value) < 1024 or unit == "TiB":
            return f"{value:g} B" if unit == "B" else f"{value:.2f} {unit}"
        value /= 1024


def scope_summary(rows):
    result = {}
    for group, label in GROUPS:
        members = [row for row in rows if row["group"] == group]
        required = [row for row in members if row["required"]]
        result[group] = {"label": label, "selected": bool(members),
                         "ready": all(row["status"] == "ready" for row in required) if members else None,
                         "ready_count": sum(row["status"] == "ready" for row in required),
                         "required_count": len(required)}
    return result


def entry_command(ctx, mode, *, remote=False):
    options = [mode]
    if ctx.managed_only:
        options += ["--managed-only"]
    if getattr(ctx, "profile_path", None):
        options += ["--profile", str(ctx.profile_path)]
    if ctx.profile["sources_root"]:
        options += ["--sources-root", ctx.profile["sources_root"]]
    if remote and getattr(ctx, "ssh_identity", None):
        options += ["--ssh-identity-file", str(ctx.ssh_identity)]
    if remote:
        options += ["--remote-access"]
        if getattr(ctx, "remote_target", None):
            options += ["--remote-target", ctx.remote_target]
    if ctx.system == "windows":
        quote = lambda text: "'" + str(text).replace("'", "''") + "'"
        return "& " + quote(ctx.here / "setup-windows.ps1") + " -Root " + quote(ctx.root) + " " + " ".join(quote(item) for item in options)
    return shlex.join(["bash", str(ctx.here / ("setup-" + ctx.system + ".sh")), *options, "--root", str(ctx.root)])


def next_actions(ctx, rows):
    scopes = scope_summary(rows)
    actions = []
    if not scopes["local"]["ready"]:
        actions.append({"title": "Select existing tools or install the gaps",
                        "detail": "The wizard first searches local installations. Reuse and downloads are shown separately and require approval.",
                        "command": entry_command(ctx, "wizard")})
    elif any(row.get("id") == "activate" and row["status"] == "ready" for row in rows):
        path = ctx.root / ("activate.ps1" if ctx.system == "windows" else "activate.sh")
        command = ". '" + str(path).replace("'", "''") + "'" if ctx.system == "windows" else "source " + shlex.quote(str(path))
        actions.append({"title": "Use the installed tools in this shell", "detail": "No shell startup file was modified.", "command": command})
    if not scopes["remote"]["ready"]:
        actions.append({"title": "Set up SSH only if this machine will participate in remote testing",
                        "detail": "Create the private key on the controller; install only its public key on the runner. Local tools do not need Remote Login.",
                        "command": entry_command(ctx, "wizard", remote=True)})
    if not scopes["sources"]["selected"]:
        actions.append({"title": "Product checkouts can wait",
                        "detail": "This Workflow checkout is enough to install tools. Later place regen, critx-workflow and critx-cert side by side and pass --sources-root; see README.md, Product sources."})
    return actions


def show_next_actions(actions):
    if actions:
        print("\nNext steps", file=sys.stderr)
        for action in actions:
            print("  " + action["title"] + ": " + action["detail"], file=sys.stderr)
            if action.get("command"):
                print("    " + terminal_text(action["command"]), file=sys.stderr)


def show(rows, metrics, *, ctx=None, verbose=False, actions=()):
    title = "CritX setup" + (" — " + ctx.system + " / " + ctx.profile["role"] if ctx else "")
    print("\n" + title, file=sys.stderr)
    if ctx:
        print("Tool directory: " + terminal_text(ctx.root), file=sys.stderr)
    for key, value in metrics.items():
        if key.endswith("_bytes") and isinstance(value, (int, float)):
            print(f"  {key}: {format_bytes(value)}", file=sys.stderr)
        elif not isinstance(value, (dict, list)):
            print(f"  {key}: {terminal_text(value)}", file=sys.stderr)
    for group, summary in scope_summary(rows).items():
        if not summary["selected"]:
            print("\n" + summary["label"] + ": optional, not selected", file=sys.stderr)
            continue
        print(f"\n{summary['label']}: {summary['ready_count']}/{summary['required_count']} required checks ready", file=sys.stderr)
        for row in rows:
            if row["group"] != group:
                continue
            advisory = " (advisory)" if not row["required"] else ""
            print(f"  [{row['status'].upper():7}] {terminal_text(row['label'])}{advisory}", file=sys.stderr)
            if verbose or row["status"] != "ready":
                print("            " + terminal_text(row["detail"]), file=sys.stderr)
                if row["action_available"]:
                    print("            Wizard action: " + row["id"], file=sys.stderr)
            if verbose:
                print("            " + terminal_text(row["impact"]), file=sys.stderr)
                print("            " + terminal_text(json.dumps(row["metrics"], sort_keys=True)), file=sys.stderr)
    show_next_actions(actions)
    print("\nSetup observations only; not product tests, remote-test qualification or release authority.", file=sys.stderr)
    if not verbose:
        print("Use --verbose for full evidence and action impacts; --report NEW_DIRECTORY saves HTML/JSON.", file=sys.stderr)


def perform(ctx, step, outcomes):
    before = probe_step(ctx, step)
    if before["status"] == "ready":
        outcomes.append({"id": step.key, "result": "already_ready", "before": before})
        return
    if before["status"] == "blocked":
        raise SetupError(before["detail"])
    if step.apply is None:
        raise SetupError("This is a manual prerequisite, not an executable setup action")
    prepare_root(ctx)
    lock = ctx.root / ".wizard-lock"
    if (ctx.root / ".bootstrap-lock").exists():
        raise SetupError("A bootstrap lock exists; reconcile that process before setup")
    try:
        lock.mkdir(mode=0o700)
    except FileExistsError as error:
        raise SetupError("A wizard lock exists; reconcile its recorded attempt, never delete it automatically") from error
    if (ctx.root / ".bootstrap-lock").exists():
        lock.rmdir()
        raise SetupError("Bootstrap acquired the root concurrently; no setup mutation started")
    attempt = {"id": step.key, "attempt": str(uuid.uuid4()), "started": datetime.now(timezone.utc).isoformat(), "before": before}
    write_private_file(lock / "owner.json", json.dumps({"pid": os.getpid(), "attempt": attempt["attempt"], "action": step.key}) + "\n")
    uncertain = False
    ctx.approved = True
    try:
        step.apply(ctx)
        after = probe_step(ctx, step)
        attempt.update({"after": after, "result": "ready" if after["status"] == "ready" else "pending"})
    except (SetupError, OSError, ValueError) as error:
        uncertain = bool(ctx.commands and ctx.commands[-1].get("failure") and ctx.commands[-1].get("cleanup"))
        attempt["cleanup_uncertain"] = uncertain
        attempt.update({"result": "failed", "error": terminal_text(str(error))})
        ctx.note("Action did not complete: " + str(error))
    except BaseException:
        uncertain = True
        attempt["result"] = "interrupted_uncertain"
        raise
    finally:
        ctx.approved = False
        outcomes.append(attempt)
        private_directory(ctx.root / "attempts")
        write_private_file(ctx.root / "attempts" / (attempt["attempt"] + ".json"), json.dumps(attempt, indent=2) + "\n")
        if not uncertain:
            (lock / "owner.json").unlink()
            lock.rmdir()


def html_report(report):
    if report.get("format") != "critx.setup-observation/3":
        raise SetupError("Use the original HTML for historical reports, or collect new /3 observations; existing-tool admission is not inferred for older records")
    esc = lambda value: html.escape(str(value), quote=True)
    scopes = scope_summary(report["checks"])
    summary = "".join("<li><strong>" + esc(value["label"]) + ":</strong> " +
                      (f"{value['ready_count']}/{value['required_count']} required checks ready" if value["selected"] else "optional, not selected") +
                      "</li>" for value in scopes.values())
    actions = "".join("<li><strong>" + esc(action["title"]) + "</strong><p>" + esc(action["detail"]) + "</p>" +
                      ("<pre><code>" + esc(action["command"]) + "</code></pre>" if action.get("command") else "") +
                      "</li>" for action in report.get("next_actions", []))
    tables = []
    for group, label in GROUPS:
        members = [row for row in report["checks"] if row["group"] == group]
        if not members:
            continue
        rows = "".join("<tr><th scope='row'>" + esc(row["label"]) + "</th><td>" + esc(row["status"]) +
                       (" (advisory)" if not row["required"] else "") + "</td><td>" + esc(row["detail"]) +
                       "<details><summary>Evidence and proposed action</summary><pre>" + esc(json.dumps(row["metrics"], indent=2)) +
                       "</pre><p>" + esc(row["impact"]) + "</p></details></td></tr>" for row in members)
        tables.append("<h2>" + esc(label) + "</h2><div class='scroll' role='region' tabindex='0' aria-label='" + esc(label) +
                      " checks'><table><thead><tr><th scope='col'>Check</th><th scope='col'>Status</th><th scope='col'>Observation and next action</th></tr></thead><tbody>" +
                      rows + "</tbody></table></div>")
    measurements = "\n".join(key + ": " + (format_bytes(value) if key.endswith("_bytes") and isinstance(value, (int, float)) else str(value))
                             for key, value in report["metrics"].items())
    return """<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>CritX setup diagnostics</title><style>
:root{color-scheme:light dark}body{font:16px/1.6 system-ui,sans-serif;margin:0;padding:2rem;max-width:100rem}h1{font-size:2rem;line-height:1.2}h2{margin-top:2.5rem}p{max-width:75ch}a{color:LinkText;text-underline-offset:.2em}a:focus-visible,summary:focus-visible,[tabindex]:focus-visible{outline:2px solid Highlight;outline-offset:3px}table{border-collapse:collapse;width:100%;text-align:left}th,td{padding:.75rem;border-bottom:1px solid GrayText;vertical-align:top}th{min-width:12rem}pre{white-space:pre-wrap;overflow-wrap:anywhere;font-size:.85rem}.scroll{overflow:auto}summary{cursor:pointer}code{font-family:ui-monospace,monospace}::selection{background:Highlight;color:HighlightText}@media(max-width:600px){body{padding:1rem}table{min-width:42rem}}@media(prefers-reduced-motion:reduce){*{scroll-behavior:auto}}
</style></head><body><h1>Native setup diagnostics</h1>""" + "<p>" + esc(report["profile"]["role"]) + " · " + esc(report["observed_at"]) + "</p><ul>" + summary + "</ul><p>Local tools, remote access and product checkouts are separate scopes. Each check describes only its named observation; no product-test, supervisor or release qualification is implied.</p><nav aria-label='Exact report files'><a href='report.json'>Observation JSON</a> · <a href='profile.json'>Reusable recipe</a> · <a href='catalog.json'>Pinned tool catalog</a></nav>" + ("<h2>Next steps</h2><ol>" + actions + "</ol>" if actions else "") + "<h2>Current measurements</h2><pre>" + esc(measurements) + "</pre>" + "".join(tables) + "<h2>Actions in this invocation</h2><pre>" + esc(json.dumps(report["actions"], indent=2)) + "</pre><p>No credentials, raw container environment or private SSH keys are included. Recipes carry no approval. Re-run diagnostics on each receiving machine; readiness is not transferred with a recipe.</p></body></html>\n"


def export(ctx, report, directory):
    directory = check_path(absolute(str(directory)))
    if directory.exists():
        raise SetupError("Report destination already exists; select a new directory")
    if ctx.root == directory or ctx.root.is_relative_to(directory):
        raise SetupError("Report directory cannot contain/replace the tool root")
    if ctx.system == "windows":
        if not directory.is_relative_to(ctx.root):
            raise SetupError("On Windows export beneath the verified private tool root")
        prepare_root(ctx)
    private_directory(directory)
    for name, value in (("report.json", report), ("profile.json", ctx.profile), ("catalog.json", tools.catalog(ctx))):
        write_private_file(directory / name, json.dumps(value, indent=2, allow_nan=False) + "\n")
    write_private_file(directory / "index.html", html_report(report))
    ctx.note("Report and reusable recipe: " + str(directory / "index.html"))


def observe_metrics(ctx, backend):
    try:
        return backend.metrics(ctx)
    except (SetupError, OSError, ValueError) as error:
        return {"observation_status": "unavailable", "reason": terminal_text(error)}


def setup_locks(ctx):
    present = [name for name in (".bootstrap-lock", ".wizard-lock") if (ctx.root / name).exists()]
    return Probe("blocked" if present else "ready",
                 "Reconcile the recorded active/uncertain attempt before explicitly removing a stale lock; no automatic deletion." if present else "No setup/bootstrap lock is present; mutation acquisition remains atomic.",
                 {"present_locks": present})


def available_steps(ctx, backend):
    steps = [Step("setup-locks", "No interrupted setup attempt", "Read-only; never clears another attempt", setup_locks)]
    if ctx.system == "linux":
        import controller_key
        steps += controller_key.steps(ctx)
    steps += backend.steps(ctx) + tools.steps(ctx)
    steps += [Step("activate", "Activate the selected tools", "Write session-only activation and private setup receipts; no shell startup edits",
                   activation.probe, activation.apply, dependencies=TOOL_ACTIONS[:-1])]
    steps += [Step("sources", "Product manifests and lockfiles", "Check existing authorized repositories; never clone or fetch",
                   sources, group="sources")]
    keys = [step.key for step in steps]
    if len(keys) != len(set(keys)) or any(step.group not in dict(GROUPS) for step in steps):
        raise SetupError("Invalid setup action registry")
    if any(dependency not in keys for step in steps for dependency in step.dependencies):
        raise SetupError("Unknown setup action dependency")
    return steps


def select_steps(ctx, steps, args):
    remote = (args.remote_access or args.check_remotes or args.ssh_public_key_file is not None
              or args.remote_target is not None or args.key_no_passphrase or args.ssh_identity_file is not None or bool(ctx.profile["ssh_public_key"])
              or (ctx.system == "windows" and bool(ctx.profile["ssh_source_cidr"]))
              or any(step.group == "remote" and step.key in args.approve for step in steps))
    selected = [step for step in steps if step.group == "local"
                or (step.group == "remote" and remote)
                or (step.group == "sources" and bool(ctx.profile["sources_root"]))]
    if ctx.system == "linux" and args.remote_target in ("mac", "windows"):
        excluded = {"winboat", "windows-ssh"} if args.remote_target == "mac" else {"mac-ssh"}
        selected = [step for step in selected if step.key not in excluded]
    order = {group: index for index, (group, _) in enumerate(GROUPS)}
    selected.sort(key=lambda step: order[step.group])
    return selected, bool(remote)


def choice(prompt, allowed):
    while True:
        answer = input(prompt).strip().lower() or "n"
        answer = {"yes": "y", "no": "n"}.get(answer, answer)
        if answer in allowed:
            return answer
        print("Choose " + ", ".join(allowed) + "; Enter skips.")


def run_actions(ctx, selected, args, outcomes):
    by_id = {step.key: step for step in selected}
    bundle = None
    for step in selected:
        if args.mode == "apply" and step.key not in args.approve:
            continue
        current = probe_step(ctx, step)
        if args.mode == "wizard" and (current["status"] in ("ready", "blocked") or step.apply is None):
            continue
        if args.mode == "wizard" and step.key in TOOL_ACTIONS and bundle is None:
            pending = [candidate for candidate in selected if candidate.key in TOOL_ACTIONS
                       and probe_step(ctx, candidate)["status"] not in ("ready", "blocked")]
            print("\nApply this exact set of local tool actions?")
            print("Profile directory: " + terminal_text(ctx.root))
            for candidate in pending:
                print("  " + candidate.key + ": " + terminal_text(probe_step(ctx, candidate)["impact"]))
            print("Reuse records existing tools without replacing them; installation applies only where listed. Native/system changes remain separate.")
            answer = choice("Apply listed actions [y], choose individually [a], skip [N], quit [q]: ", ("y", "a", "n", "q"))
            if answer == "q":
                return
            bundle = {candidate.key for candidate in pending} if answer == "y" else ("individual" if answer == "a" else set())
        approved = step.key in args.approve if args.mode == "apply" else False
        if args.mode == "wizard":
            if step.key in TOOL_ACTIONS and bundle != "individual":
                approved = step.key in bundle
            else:
                print("\n" + step.key + ": " + terminal_text(current["impact"]))
                answer = choice("Apply this action? [y/N/q]: ", ("y", "n", "q"))
                if answer == "q":
                    return
                approved = answer == "y"
        if not approved:
            continue
        prerequisites = [dependency for dependency in current["dependencies"]
                         if dependency not in by_id or probe_step(ctx, by_id[dependency])["status"] != "ready"]
        if prerequisites or current["status"] == "blocked":
            detail = "Needs ready action(s): " + ", ".join(prerequisites) if prerequisites else current["detail"]
            ctx.note(step.key + ": not run. " + detail)
            outcomes.append({"id": step.key, "result": "blocked", "error": detail})
            continue
        perform(ctx, step, outcomes)
        ctx.note(step.key + ": " + outcomes[-1]["result"])
        if outcomes[-1]["result"] == "pending":
            ctx.note(outcomes[-1]["after"]["detail"])
        if outcomes[-1]["result"] in ("failed", "interrupted_uncertain"):
            ctx.note("Stopped after an unsuccessful action. Inspect its recorded outcome before explicitly resuming.")
            return


def main(argv=None):
    args = arguments(argv)
    if os.name != "nt" and os.geteuid() == 0:
        raise SetupError("Use an ordinary dedicated test account. Individual native prerequisites explain any administrator step.")
    profile = load_profile(args)
    for field, origin in getattr(args, "discovered", {}).items():
        print(f"Detected {field}={profile[field]} — {origin}", file=sys.stderr)
    ctx = Context(profile)
    ctx.managed_only = args.managed_only
    ctx.check_remotes = args.check_remotes
    ctx.host_key_aliases = {"windows": args.windows_host_key_alias, "mac": args.mac_host_key_alias}
    ctx.key_no_passphrase = args.key_no_passphrase
    ctx.profile_path = args.profile
    ctx.remote_target = args.remote_target
    ctx.ssh_identity = None
    if args.ssh_identity_file is not None:
        path = check_path(args.ssh_identity_file.expanduser().absolute())
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1 or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise SetupError("Select your own regular private identity with mode 0600 or stricter; links and shared keys are refused")
        ctx.ssh_identity = path
    backend = importlib.import_module(ctx.system + "_backend")
    registry = available_steps(ctx, backend)
    selected, remote_selected = select_steps(ctx, registry, args)
    if args.mode == "wizard":
        ctx.profile = configure(ctx.profile, remote_access=remote_selected)
        registry = available_steps(ctx, backend)
        selected, remote_selected = select_steps(ctx, registry, args)
    keys = [step.key for step in selected]
    if len(args.approve) != len(set(args.approve)) or any(key not in keys for key in args.approve):
        raise SetupError("Approvals must name unique actions available on this platform; run plan to see their IDs")
    if any(step.apply is None and step.key in args.approve for step in selected):
        raise SetupError("This prerequisite needs manual input first; select its required settings and run plan")
    observations = [probe_step(ctx, step) for step in selected]
    actual_metrics = observe_metrics(ctx, backend)
    observed_at = datetime.now(timezone.utc).isoformat()
    show(observations, actual_metrics, ctx=ctx, verbose=args.verbose or args.mode == "plan",
         actions=next_actions(ctx, observations) if args.mode in ("doctor", "plan") else ())
    outcomes = []
    if args.mode in ("wizard", "apply"):
        if any(row["id"] in ("windows-native", "macos-platform") and row["status"] != "ready" for row in observations):
            raise SetupError("Use a native, non-translated runtime before installing tools")
        run_actions(ctx, selected, args, outcomes)
        if outcomes:
            observations = [probe_step(ctx, step) for step in selected]
            actual_metrics = observe_metrics(ctx, backend)
            observed_at = datetime.now(timezone.utc).isoformat()
            show(observations, actual_metrics, ctx=ctx, verbose=args.verbose, actions=next_actions(ctx, observations))
        else:
            ctx.note("\nNo setup actions were applied.")
            show_next_actions(next_actions(ctx, observations))
    report = {"format": "critx.setup-observation/3", "observed_at": observed_at,
              "profile": ctx.profile, "catalog_sha256": sha256(HERE / "catalog.json"),
              "wizard_python": {"version": sys.version.split()[0], "executable": sys.executable},
              "wizard_sources": {p.name: {"bytes": p.stat().st_size, "sha256": sha256(p)} for p in HERE.iterdir() if p.is_file() and p.suffix in (".py", ".sh", ".ps1", ".json", ".tsv")},
              "discovered_defaults": getattr(args, "discovered", {}),
              "metrics": actual_metrics, "checks": observations, "actions": outcomes, "commands": ctx.commands,
              "scopes": scope_summary(observations), "next_actions": next_actions(ctx, observations),
              "selection": {"remote_access": remote_selected, "remote_target": args.remote_target if ctx.system == "linux" else None,
                            "tool_policy": "managed-only" if ctx.managed_only else "discover-then-approve"},
              "setup_ready": all(row["status"] == "ready" for row in observations if row["required"]),
              "requested_actions_ready": (all(any(outcome["id"] == key and outcome["result"] in ("ready", "already_ready") for outcome in outcomes) for key in args.approve)
                                          if args.mode == "apply" else None),
              "product_tests": "not_run", "native_supervisor_qualification": "not_established", "authority": "not_established"}
    if args.report:
        export(ctx, report, args.report)
    elif outcomes and (ctx.root / ".critx-test-environment.json").is_file():
        export(ctx, report, ctx.root / "reports" / (datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ-") + uuid.uuid4().hex[:8]))
    if args.mode == "apply":
        ctx.note("Requested actions " + ("completed." if report["requested_actions_ready"] else "incomplete.") + " Overall setup readiness is reported separately.")
    if args.json:
        print(json.dumps(report, indent=2, allow_nan=False))
    ready = report["requested_actions_ready"] if args.mode == "apply" else report["setup_ready"]
    return 0 if ready else 2


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except (SetupError, OSError, ValueError) as error:
        print("Setup refused: " + terminal_text(error), file=sys.stderr)
        raise SystemExit(2)
    except (KeyboardInterrupt, EOFError):
        print("Setup interrupted. Inspect any retained attempt/lock before resuming; no automatic retry.", file=sys.stderr)
        raise SystemExit(130)
