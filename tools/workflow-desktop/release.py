"""Pass the selected native release coordinates to the operator CLI or inspect-only MCP."""
import argparse
import os
import shlex

from common import private_file, tool

COMMANDS = {"bootstrap", "create", "approve", "inspect", "run", "control", "resume",
            "recover", "reconcile", "help", "--help", "-h", "--version", "-V"}


def selection(config):
    selected = config.get("release")
    if not selected:
        raise ValueError("explicit native release selection required")
    private_file(selected["database_url_file"])
    return selected


def native_argv(config):
    selected = selection(config)
    return [tool(config, "release"), "--state-dir", selected["state_dir"],
            "--database-url-file", selected["database_url_file"]]


def confirm(command):
    # Read the owning terminal, never a piped agent answer or an invented approval.
    expected = shlex.join(command)
    with open("/dev/tty", "r", encoding="utf-8") as reader, open(
            "/dev/tty", "w", encoding="utf-8", buffering=1) as writer:
        if not os.isatty(reader.fileno()) or not os.isatty(writer.fileno()):
            raise ValueError("native mutation requires an operator terminal")
        writer.write("Native operation; acceptance/effect authority remain yours.\n"
                     "Type the exact operation to execute, or anything else to refuse:\n"
                     + expected + "\n> ")
        if reader.readline(16385).rstrip("\n") != expected:
            raise ValueError("native operation not confirmed")


def release(config, args):
    command = ["--help"] if getattr(args, "native_help", False) else list(args.native)
    if command[:1] == ["--"]:
        command.pop(0)
    if not command:
        command = ["--help"]
    if command[0] not in COMMANDS or any(
            value.split("=", 1)[0] in {"--state-dir", "--database-url-file"}
            for value in command):
        raise ValueError("select release coordinates in the private configuration")
    argv = native_argv(config) + command
    if command[0] not in {"inspect", "help", "--help", "-h", "--version", "-V"}:
        confirm(command)
    os.execv(argv[0], argv)


def release_mcp(config, args):
    argv = native_argv(config) + ["mcp"]
    # No startup output, framing adapter, worker activation or tool expansion.
    os.execv(argv[0], argv)


def register(subparsers):
    parser = subparsers.add_parser("release", add_help=False, help="explicit native release operation")
    parser.add_argument("native", nargs=argparse.REMAINDER)
    parser.add_argument("--help", "-h", action="store_true", dest="native_help")
    parser.set_defaults(handler=release)
    parser = subparsers.add_parser("release-mcp", help="native inspect-only stdio MCP")
    parser.set_defaults(handler=release_mcp)
