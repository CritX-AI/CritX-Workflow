"""One explicitly generated native OpenSSH identity; no personal-key discovery."""
from __future__ import annotations

import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import stat
import sys

from environment_core import (Probe, SetupError, Step, check_path, private_directory,
                              public_key, strict_json, windows_custody)

FORMAT = "critx.controller-key/1"
PRIVATE_NAME = "controller_ed25519"
PUBLIC_NAME = PRIVATE_NAME + ".pub"
BINDING_NAME = PRIVATE_NAME + ".json"
NAMES = {PRIVATE_NAME, PUBLIC_NAME, BINDING_NAME}


def _directory(path):
    check_path(path)
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode):
        raise SetupError("Controller SSH path must be a private directory")
    if os.name != "nt" and (info.st_uid != os.getuid() or info.st_mode & 0o077):
        raise SetupError("Controller SSH directory must be owned by you and mode 0700")
    windows_custody(path, private=True)


def _read(path, *, private, limit=16384):
    check_path(path)
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
        raise SetupError("Controller key files must be regular, non-linked single-link files")
    with os.fdopen(os.open(path, flags), "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
            raise SetupError("Controller key files must be regular, non-linked single-link files")
        if os.name != "nt":
            forbidden = 0o077 if private else 0o022
            if info.st_uid != os.getuid() or info.st_mode & forbidden:
                raise SetupError("Controller key ownership/permissions are unsafe; private files require mode 0600 or stricter")
        windows_custody(path, private=private)
        if info.st_size > limit:
            raise SetupError("Controller key file exceeds its bounded size")
        raw = stream.read(limit + 1)
        if len(raw) > limit:
            raise SetupError("Controller key file exceeds its bounded size")
        return raw


def _public(raw):
    try:
        text = raw.decode("ascii")
        if text.endswith("\r\n"):
            text = text[:-2]
        elif text.endswith("\n"):
            text = text[:-1]
        key = public_key(text)
    except UnicodeError as error:
        raise SetupError("Controller public key must be an ASCII Ed25519 public key") from error
    if not key.startswith("ssh-ed25519 "):
        raise SetupError("Controller public key must be Ed25519")
    blob = base64.b64decode(key.split()[1], validate=True)
    return "SHA256:" + base64.b64encode(hashlib.sha256(blob).digest()).decode("ascii").rstrip("=")


def _admit(ctx):
    directory = ctx.root / "ssh"
    check_path(directory)
    if not directory.exists():
        return None
    _directory(ctx.root)
    _directory(directory)
    if {path.name for path in directory.iterdir()} != NAMES:
        raise SetupError("Partial or unrecognized controller key state; inspect the retained ssh directory manually. No files are adopted, overwritten or deleted")
    binding = strict_json(_read(directory / BINDING_NAME, private=True, limit=4096))
    if (not isinstance(binding, dict) or set(binding) != {"format", "private_sha256", "public_sha256", "invocation"}
            or binding["format"] != FORMAT
            or binding["invocation"] not in {"native-passphrase-prompt", "explicit-empty-passphrase"}
            or any(not isinstance(binding[key], str) or not re.fullmatch(r"[0-9a-f]{64}", binding[key])
                   for key in ("private_sha256", "public_sha256"))):
        raise SetupError("Unrecognized controller key binding; inspect manually without adopting existing keys")
    public = _read(directory / PUBLIC_NAME, private=False)
    fingerprint = _public(public)
    if hashlib.sha256(public).hexdigest() != binding["public_sha256"]:
        raise SetupError("Controller public key differs from its generated binding; no automatic repair")
    private = _read(directory / PRIVATE_NAME, private=True)
    if hashlib.sha256(private).hexdigest() != binding["private_sha256"]:
        raise SetupError("Controller private identity differs from its generated binding; no automatic repair")
    return {"identity_path": str(directory / PRIVATE_NAME), "public_key_path": str(directory / PUBLIC_NAME),
            "fingerprint": fingerprint, "invocation": binding["invocation"]}


def identity(ctx) -> Path | None:
    """Return only the complete, safely bound generated identity, never a personal key."""
    try:
        admitted = _admit(ctx)
    except OSError as error:
        raise SetupError("Controller key custody could not be inspected; retain the directory and inspect manually before retrying") from error
    return Path(admitted["identity_path"]) if admitted else None


def _handoff(values):
    return {
        "public_transfer": f"Transfer only {values['public_key_path']} through your approved channel; compare fingerprint {values['fingerprint']} before separately approving remote public-key admission. Never transfer the private identity.",
        "ssh_add": ["ssh-add", values["identity_path"]],
        "use_identity": ["ssh", "-o", "IdentitiesOnly=yes", "-o", "ForwardAgent=no", "-i", values["identity_path"]],
        "authentication": "not_checked",
        "passphrase_policy": "Native prompt/explicit empty-passphrase invocation recorded only; encryption policy is not established.",
    }


def probe(ctx):
    values = _admit(ctx)
    if values is None:
        program = ctx.which("ssh-keygen")
        return Probe("missing" if program else "blocked",
                     "No generated controller identity. Approve controller-key to create Ed25519 with native passphrase prompts; unattended creation requires explicit --key-no-passphrase."
                     if program else "Install the native OpenSSH client (ssh-keygen), then explicitly approve controller-key; no installer is run by this action.",
                     {"identity_path": str(ctx.root / "ssh" / PRIVATE_NAME),
                      "public_key_path": str(ctx.root / "ssh" / PUBLIC_NAME), "ssh_keygen": program})
    values.update(_handoff(values))
    return Probe("ready", "Generated Ed25519 identity and public binding admitted locally; remote authentication and test readiness are not established.", values)


def generate(ctx):
    if not ctx.approved:
        raise SetupError("Controller key generation requires current explicit action approval")
    if identity(ctx) is not None:
        raise SetupError("A generated controller key already exists; it will not be overwritten")
    unattended = bool(getattr(ctx, "key_no_passphrase", False))
    if not unattended and (not sys.stdin.isatty() or not sys.stdout.isatty()):
        raise SetupError("Controller key generation needs an interactive terminal for native passphrase prompts. Re-run in a terminal, or explicitly select --key-no-passphrase to create an unencrypted identity; no key files were created")
    program = ctx.which("ssh-keygen")
    if not program:
        raise SetupError("Install the native OpenSSH client (ssh-keygen) before controller key generation")
    private_directory(ctx.root)
    directory = ctx.root / "ssh"
    check_path(directory)
    try:
        directory.mkdir(mode=0o700)
    except FileExistsError as error:
        raise SetupError("Controller ssh directory appeared before generation; inspect manually, no adoption or retry") from error
    _directory(directory)
    path = directory / PRIVATE_NAME
    command = [program, "-t", "ed25519", "-f", str(path), "-C", "critx-controller"]
    if unattended:
        ctx.change([*command, "-N", ""], timeout=300)
    else:
        ctx.interact(command, timeout=300)
    if {item.name for item in directory.iterdir()} != {PRIVATE_NAME, PUBLIC_NAME}:
        raise SetupError("Native key generation left partial or unexpected files; inspect retained state manually, no retry")
    public = _read(directory / PUBLIC_NAME, private=False)
    _public(public)
    private = _read(path, private=True)
    binding = {"format": FORMAT, "private_sha256": hashlib.sha256(private).hexdigest(),
               "public_sha256": hashlib.sha256(public).hexdigest(),
               "invocation": "explicit-empty-passphrase" if unattended else "native-passphrase-prompt"}
    ctx.write_private(directory / BINDING_NAME, json.dumps(binding) + "\n")
    result = probe(ctx)
    ctx.note(f"Public key to transfer: {result.metrics['public_key_path']}\nFingerprint: {result.metrics['fingerprint']}\nKeep the private key on this controller; admit only the .pub file on the runner.")
    ctx.note("For a passphrase-protected key, load it into your existing agent before batch checks:\n  " + shlex.join(result.metrics["ssh_add"]))
    ctx.note("Connect with this explicit identity (append the intended user@host; compare the runner's host-key fingerprint first):\n  " + shlex.join(result.metrics["use_identity"]))
    ctx.note(result.metrics["passphrase_policy"] + " Remote authentication has not been checked.")


def steps(ctx):
    return [Step("controller-key", "Controller Ed25519 identity",
                 "Create one native OpenSSH keypair in the private tool root only; native passphrase prompt by default. No agent, authorized_keys, known_hosts or personal keys are changed.",
                 probe, generate, required=False, group="remote")]
