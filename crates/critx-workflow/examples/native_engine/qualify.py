#!/usr/bin/env python3
"""Run the source-owned native consumer in an explicitly selected namespace.

The default is unprivileged user/mount setup. --root-mount-setup is a separately
authorized mount-only entry: trusted isolated Python, private mount namespace,
then complete identity/capability drop before the existing prepared-root flow.
No sudo fallback, image acquisition, global mount or host-policy change exists.
"""
import os
import sys

# Check before importing anything outside Python's built-in/frozen bootstrap.
# A privileged caller must also supply a trusted interpreter/stdlib and clean
# loader environment; flags cannot undo code loaded before this script starts.
if (os.getuid() == 0 or os.geteuid() == 0) and not (sys.flags.isolated and sys.flags.no_site):
    sys.exit("root mount setup requires trusted Python with -I -S")
import argparse
import ctypes
import json
import contextlib
from pathlib import Path
import stat
import subprocess

LIMIT = 8 * 1024 * 1024
ALLOCATIONS = 128
MAP_KEYS = {"subuid_start", "subuid_count", "subgid_start", "subgid_count"}
KEYS = {"root", "installation", "executable", "podman", "oci", "tool", "strace",
        "dependencies", "image", "storage_root", "conmon", "unshare", "uidmap", "gidmap"} | MAP_KEYS


def fail(message):
    raise RuntimeError(message)


def pairs(items):
    result = {}
    for key, value in items:
        if key in result:
            fail("duplicate configuration key: " + key)
        result[key] = value
    return result


def config_file(path, owner_uid=None, owner_gid=None):
    if owner_uid is None:
        private_file(path)
        with path.open("rb") as source:
            raw = source.read(1024 * 1024 + 1)
    else:
        # Pin safe ancestry and the exact private file before reading any JSON.
        # O_NONBLOCK prevents a substituted special file from blocking open.
        with safe_directory(path.parent, owner_uid) as parent:
            item = os.fstat(parent)
            if item.st_uid != owner_uid or stat.S_IMODE(item.st_mode) != 0o700:
                fail("configuration parent must be owner-held 0700")
            fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC,
                         dir_fd=parent)
            with os.fdopen(fd, "rb") as source:
                item = os.fstat(source.fileno())
                if (not stat.S_ISREG(item.st_mode) or item.st_uid != owner_uid or
                        item.st_gid != owner_gid or stat.S_IMODE(item.st_mode) != 0o600 or item.st_nlink != 1):
                    fail("configuration must be named-owner UID/GID, regular, single-link, 0600")
                raw = source.read(1024 * 1024 + 1)
    if len(raw) > 1024 * 1024:
        fail("configuration exceeds 1 MiB")
    config = json.loads(raw, object_pairs_hook=pairs)
    if not isinstance(config, dict) or set(config) != KEYS:
        fail("configuration requires exactly: " + ", ".join(sorted(KEYS)))
    if not isinstance(config["dependencies"], list) or len(config["dependencies"]) > 256:
        fail("dependencies must be the explicit nonsecret installed-file closure (<=256)")
    for key in MAP_KEYS:
        if type(config[key]) is not int or not 0 < config[key] < 2**32:
            fail("explicit allocated subordinate mapping integer required: " + key)
    for kind, own in (("uid", os.getuid() if owner_uid is None else owner_uid),
                      ("gid", os.getgid() if owner_gid is None else owner_gid)):
        start, count = config["sub" + kind + "_start"], config["sub" + kind + "_count"]
        if start <= 65535 or count < 65536 or start + count >= 2**32 or start <= own < start + count:
            fail("explicit nonoverlapping allocated subordinate range >=65536 required: " + kind)
    for key in KEYS - {"dependencies", "image"} - MAP_KEYS:
        if not isinstance(config[key], str):
            fail("absolute path string required: " + key)
        absolute(Path(config[key]))
    for key in ("uidmap", "gidmap"):
        helper_selector(config[key], os.getuid() if owner_uid is None else owner_uid)
    for item in config["dependencies"]:
        if not isinstance(item, str):
            fail("dependency path string required")
        absolute(Path(item))
    image = config["image"]
    if not isinstance(image, str) or len(image) != 71 or not image.startswith("sha256:") or any(c not in "0123456789abcdef" for c in image[7:]):
        fail("image must name one pre-existing immutable local sha256 image ID")
    return config


def absolute(path):
    if (not path.is_absolute() or str(path).startswith("//") or
            any(part in {"..", "."} for part in path.parts) or "\0" in str(path)):
        fail("absolute non-traversing path required: " + str(path))
    for ancestor in reversed([path, *path.parents]):
        if not ancestor.exists():
            continue
        item = ancestor.lstat()
        if stat.S_ISLNK(item.st_mode):
            fail("symlink component rejected: " + str(ancestor))
        if item.st_mode & 0o022 and not (stat.S_ISDIR(item.st_mode) and item.st_mode & stat.S_ISVTX):
            fail("writable native ancestor rejected: " + str(ancestor))


def helper_selector(value, owner_uid):
    """Validate selected native files only; never run or create helper lookup."""
    path = Path(value)
    if str(path.resolve(strict=True)) != value:
        fail("explicit canonical mapping-helper path required")
    with safe_directory(path.parent, owner_uid) as parent:
        fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC,
                     dir_fd=parent)
        try:
            item = os.fstat(fd)
            if (not stat.S_ISREG(item.st_mode) or item.st_uid not in {0, owner_uid} or
                    item.st_mode & 0o022 or item.st_nlink != 1):
                fail("custody-safe installed mapping-helper file required")
        finally:
            os.close(fd)


def private_file(path):
    absolute(path)
    item = path.stat()
    if not stat.S_ISREG(item.st_mode) or item.st_uid != os.getuid() or item.st_mode & 0o077 or item.st_nlink != 1:
        fail("owner-only regular single-link file required: " + str(path))


def private_dir(path):
    absolute(path)
    item = path.stat()
    if not stat.S_ISDIR(item.st_mode) or item.st_uid != os.getuid() or stat.S_IMODE(item.st_mode) != 0o700:
        fail("owner-only directory required: " + str(path))


def save(path, body):
    with path.open("xb") as output:
        os.fchmod(output.fileno(), 0o600)
        output.write(body)
        output.flush()
        os.fsync(output.fileno())


@contextlib.contextmanager
def safe_directory(path, owner_uid):
    """Pin nonsymlink ancestry; only root/the named owner may control it."""
    if not path.is_absolute() or str(path).startswith("//") or ".." in path.parts:
        fail("absolute non-traversing directory required")
    fd = os.open("/", os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        for part in (None, *path.parts[1:]):
            if part is not None:
                child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                                dir_fd=fd)
                os.close(fd)
                fd = child
            item = os.fstat(fd)
            sticky_root = item.st_uid == 0 and item.st_mode & stat.S_ISVTX
            if item.st_uid not in {0, owner_uid} or (item.st_mode & 0o022 and not sticky_root):
                fail("unsafe privileged setup ancestry: " + str(path))
        yield fd
    finally:
        os.close(fd)


def process_status():
    fields = {}
    for line in Path("/proc/self/status").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in {"Uid", "Gid", "Groups", "CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb", "NoNewPrivs"}:
            fields[key] = value.split()
    if set(fields) != {"Uid", "Gid", "Groups", "CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb", "NoNewPrivs"}:
        fail("complete actual Linux identity/capability observation required")
    return fields


def drop_setup_identity(libc, uid, gid):
    libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
    libc.prctl.restype = ctypes.c_int

    def prctl(option, arg=0):
        result = libc.prctl(option, arg, 0, 0, 0)
        if result < 0:
            fail("identity-drop prctl failed: " + os.strerror(ctypes.get_errno()))
        return result

    prctl(8, 0)       # PR_SET_KEEPCAPS: never preserve elevated permitted caps.
    prctl(47, 4)      # PR_CAP_AMBIENT / PR_CAP_AMBIENT_CLEAR_ALL.
    os.setgroups([])
    os.setresgid(gid, gid, gid)
    os.setresuid(uid, uid, uid)

    class Header(ctypes.Structure):
        _fields_ = [("version", ctypes.c_uint32), ("pid", ctypes.c_int)]

    class Data(ctypes.Structure):
        _fields_ = [("effective", ctypes.c_uint32), ("permitted", ctypes.c_uint32),
                    ("inheritable", ctypes.c_uint32)]

    libc.capset.argtypes = [ctypes.POINTER(Header), ctypes.POINTER(Data)]
    libc.capset.restype = ctypes.c_int
    header, caps = Header(0x20080522, 0), (Data * 2)()  # Linux capability ABI v3.
    if libc.capset(ctypes.byref(header), caps):
        fail("capability clearing failed: " + os.strerror(ctypes.get_errno()))
    prctl(47, 4)
    observed = process_status()
    if (observed["Uid"] != [str(uid)] * 4 or observed["Gid"] != [str(gid)] * 4 or
            observed["Groups"] or any(int(observed[key][0], 16) != 0
                                    for key in ("CapInh", "CapPrm", "CapEff", "CapAmb")) or prctl(7) != 0):
        fail("actual identity/capability drop verification failed")
    # Do not set no_new_privs or clear the bounding set: the *nonroot* runtime
    # may still need its already installed rootless newuidmap/newgidmap helpers.
    observed["KeepCaps"] = 0
    return observed


def root_mount_setup(config, installation, command, uid, gid):
    """Only fixed stdlib/syscalls run here; no selected executable is invoked."""
    if sys.platform != "linux" or os.uname().machine != "x86_64" or os.getresuid() != (0, 0, 0):
        fail("explicit mount-only setup requires Linux x86_64 real/effective/saved root")
    # Full initial-namespace maps avoid the known overflow-root custody failure.
    for name in ("uid_map", "gid_map"):
        if Path("/proc/self/" + name).read_text().split() != ["0", "0", "4294967295"]:
            fail("mount-only setup must preserve the initial user namespace")
    original = {name: os.readlink("/proc/self/ns/" + name) for name in ("mnt", "user", "pid")}
    if original["user"] != os.readlink("/proc/1/ns/user"):
        fail("initial user namespace observation disagrees with proc PID 1")
    system_root = os.stat("/")
    if system_root.st_uid != 0:
        fail("initial system-root ownership must remain UID 0")
    root = Path(config["root"])
    output = Path(installation or config["installation"])
    absolute(output)
    if output.parent != root or output.name == "allocations":
        fail("installation must be an absent direct-child file of the fresh root")
    with safe_directory(root.parent, uid) as parent:
        item = os.fstat(parent)
        if item.st_uid != uid or stat.S_IMODE(item.st_mode) != 0o700:
            fail("fresh root requires an owner-held 0700 parent")
        try:
            os.stat(root.name, dir_fd=parent, follow_symlinks=False)
        except FileNotFoundError:
            pass
        else:
            fail("root must be absent; never reset/reuse native history")
        libc = ctypes.CDLL(None, use_errno=True)
        libc.unshare.argtypes = [ctypes.c_int]
        libc.unshare.restype = ctypes.c_int
        if libc.unshare(0x00020000):  # CLONE_NEWNS only; no user/PID namespace.
            fail("authorized private mount namespace unavailable: " + os.strerror(ctypes.get_errno()))
        private = {name: os.readlink("/proc/self/ns/" + name) for name in ("mnt", "user", "pid")}
        if private["mnt"] == original["mnt"] or any(private[name] != original[name] for name in ("user", "pid")):
            fail("mount-only namespace identity invariant failed")
        mount(None, "/", None, (1 << 14) | (1 << 18), None)  # MS_REC | MS_PRIVATE first.

        @contextlib.contextmanager
        def fresh_directory(parent_fd, name):
            os.mkdir(name, mode=0o700, dir_fd=parent_fd)  # EEXIST always refuses.
            fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                         dir_fd=parent_fd)
            try:
                os.fchown(fd, uid, gid)
                os.fchmod(fd, 0o700)
                yield fd
            finally:
                os.close(fd)

        with fresh_directory(parent, root.name) as root_fd:
            with fresh_directory(root_fd, "allocations") as allocations:
                for number in range(ALLOCATIONS):
                    with fresh_directory(allocations, str(number)) as allocation:
                        for name in ("work", "output", "scratch"):
                            with fresh_directory(allocation, name) as target:
                                if name != "work":
                                    # Descriptor-selected targets cannot escape the pinned tree.
                                    mount("tmpfs", "/proc/self/fd/" + str(target), "tmpfs", 2 | 4 | 8,
                                          f"size={LIMIT},mode=0700,uid={uid},gid={gid}")
    # All mount descriptors are closed before any nonroot runtime can execute.
    dropped = drop_setup_identity(libc, uid, gid)
    if any(os.readlink("/proc/self/ns/" + name) != private[name] for name in private):
        fail("namespace changed during identity drop")
    current_root = os.stat("/")
    if (current_root.st_uid, current_root.st_gid) != (system_root.st_uid, system_root.st_gid):
        fail("system-root ownership observation changed after identity drop")
    unprivileged_entrypoint(Path(config["executable"]))
    if command:
        unprivileged_entrypoint(Path(command[0]))
    inside(config, installation, command, original["mnt"], prepared=True,
           setup_evidence={"setup_mode": "root-mount-only", "original_user_namespace": original["user"],
                           "private_user_namespace": private["user"], "original_pid_namespace": original["pid"],
                           "private_pid_namespace": private["pid"], "dropped_identity": dropped,
                           "system_root_owner": {"uid": current_root.st_uid, "gid": current_root.st_gid}})


def unprivileged_entrypoint(path):
    """Directly selected entrypoints may not restore privilege on exec."""
    absolute(path)
    with safe_directory(path.parent, os.getuid()) as parent:
        fd = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK,
                     dir_fd=parent)
        try:
            item = os.fstat(fd)
            if (not stat.S_ISREG(item.st_mode) or item.st_uid not in {0, os.getuid()} or
                    item.st_mode & 0o6022 or item.st_nlink != 1 or "security.capability" in os.listxattr(fd)):
                fail("non-setid, capability-free, custody-safe runtime/consumer entrypoint required: " + str(path))
        finally:
            os.close(fd)
    # All ancestors permit rename only by root/the owner (or are root-owned
    # sticky directories). Path execution relies only on those trusted actors;
    # another local account cannot replace the checked inode.

def mount(source, target, filesystem, flags, data):
    libc = ctypes.CDLL(None, use_errno=True)
    libc.mount.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_ulong, ctypes.c_char_p]
    libc.mount.restype = ctypes.c_int
    enc = lambda value: None if value is None else os.fsencode(value)
    if libc.mount(enc(source), enc(target), enc(filesystem), flags, enc(data)):
        error = ctypes.get_errno()
        fail("private namespace mount prerequisite unavailable: " + os.strerror(error) +
             "; no sudo or global mount fallback")


def inside(config, installation, command, original_namespace, prepared=False, setup_evidence=None):
    if not prepared and os.readlink("/proc/self/ns/mnt") == original_namespace:
        fail("refusing filesystem setup in original host mount namespace")
    if os.getuid() == 0 or os.geteuid() != os.getuid():
        fail("non-root local account required before native qualification")
    if not prepared:
        # This propagation change is inside the new mount namespace only.
        mount(None, "/", None, (1 << 14) | (1 << 18), None)  # MS_REC | MS_PRIVATE
    root = Path(config["root"])
    absolute(root)
    if prepared:
        private_dir(root)
        if {path.name for path in root.iterdir()} != {"allocations"}:
            fail("prepared root must contain only the fresh allocations directory")
        private_dir(root / "allocations")
        if {path.name for path in (root / "allocations").iterdir()} != {str(n) for n in range(ALLOCATIONS)}:
            fail("prepared allocations must be exactly the 128 fresh triples")
        for number in range(ALLOCATIONS):
            if {path.name for path in (root / "allocations" / str(number)).iterdir()} != {"work", "output", "scratch"}:
                fail("prepared allocation must contain exactly work/output/scratch")
    else:
        root.mkdir(mode=0o700)  # Never reset an old qualification/effect root.
    private_dir(root)
    private_dir(Path(config["storage_root"]))
    installation = Path(installation or config["installation"])
    absolute(installation)
    if installation.exists():
        fail("installation output already exists; retain original qualification")
    if installation.parent != root:
        fail("installation output must be a direct child of the fresh private root")
    for name in ("home", "config", "xdg", "runroot", "tmp", "hooks", "allocations"):
        if prepared and name == "allocations":
            private_dir(root / name)
        else:
            (root / name).mkdir(mode=0o700)
    # Fixed source policy: no hooks, automatic init, lifecycle observers, injected
    # environment or host volume/device configuration. These exact bytes are
    # enrolled and rehashed by the native consumer and LocalRunner.
    quote = lambda value: json.dumps(str(value))
    containers = ('[containers]\ninit = false\nread_only = true\nenv = []\n'
                  'env_host = false\nhttp_proxy = false\nvolumes = []\ndevices = []\n'
                  'default_ulimits = []\n[engine]\nevents_logger = "none"\n'
                  'cgroup_manager = "cgroupfs"\nconmon_path = [' + quote(config["conmon"]) + ']\n'
                  'conmon_env_vars = []\nhooks_dir = [' + quote(root / "hooks") + ']\n')
    storage = ('[storage]\ndriver = "vfs"\ngraphroot = ' + quote(config["storage_root"]) +
               '\nrunroot = ' + quote(root / "runroot") + '\n')
    save(root / "containers.conf", containers.encode())
    save(root / "storage.conf", storage.encode())
    save(root / "registries.conf", b'unqualified-search-registries = []\n')
    devices = []
    for number in range(ALLOCATIONS):
        allocation = root / "allocations" / str(number)
        if not prepared:
            allocation.mkdir(mode=0o700)
            for name in ("work", "output", "scratch"):
                (allocation / name).mkdir(mode=0o700)
            for name in ("output", "scratch"):
                mount("tmpfs", str(allocation / name), "tmpfs", 2 | 4 | 8,
                      f"size={LIMIT},mode=0700,uid={os.getuid()},gid={os.getgid()}")
        private_dir(allocation)
        for name in ("work", "output", "scratch"):
            private_dir(allocation / name)
            if any((allocation / name).iterdir()):
                fail("single-use prepared allocation is not empty: " + str(allocation / name))
        ids = [os.stat(allocation / name).st_dev for name in ("work", "output", "scratch")]
        if len(set(ids)) != 3:
            fail("three pairwise distinct owned filesystem device IDs unavailable")
        for name in ("output", "scratch"):
            fs = os.statvfs(allocation / name)
            if fs.f_blocks * fs.f_frsize != LIMIT:
                fail("whole tmpfs capacity does not equal the admitted 8 MiB bound")
        devices.append({"allocation": number, "device_ids": ids, "capacity_each": LIMIT})
    native = {key: config[key] for key in ("root", "podman", "oci", "tool", "strace", "dependencies", "image", "storage_root", "conmon", "uidmap", "gidmap")}
    native["installation"] = str(installation)
    native_path = root / "native-config.json"
    save(native_path, json.dumps(native, separators=(",", ":")).encode())
    namespace = {"format": "critx-native-private-namespace/1",
                 "host_mount_namespace": original_namespace, "private_mount_namespace": os.readlink("/proc/self/ns/mnt"),
                 "uid": os.getuid(), "gid": os.getgid(), "allocations": devices,
                 "global_mounts_modified": False, "pid_namespace_selected": False}
    if setup_evidence is not None:
        namespace.update(setup_evidence)
    save(root / "namespace.json", json.dumps(namespace, separators=(",", ":")).encode())
    # Only the default *new user namespace* path retains namespace-local caps.
    # Root mount-only setup has already verified zero setup capabilities and
    # all real/effective/saved/fs identities before reaching this nonroot flow.
    # Workloads independently use cap-drop=ALL and no-new-privileges.
    completed = subprocess.run([config["executable"], str(native_path)], env={},
                               stdin=subprocess.DEVNULL, timeout=900, check=False)
    if completed.returncode:
        fail("native qualification failed closed; retain private root, command stderr, traces and original container IDs")
    private_file(installation)
    if command:
        # Same user/mount and original PID namespace. No shell is implicit. An
        # operator may explicitly select their own reviewed launcher as COMMAND.
        os.execve(command[0], command, {})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--installation", help="exact future Installation output path (direct child of fresh root)")
    parser.add_argument("--prepared-roots", action="store_true",
                        help="use exact owner-prepared fresh tmpfs triples; perform NO mount/unshare operation")
    parser.add_argument("--root-mount-setup", action="store_true",
                        help="explicitly authorized root mount-only setup, then verified nonroot identity/capability drop")
    parser.add_argument("--owner-uid", type=int, help="explicit nonzero owner UID for --root-mount-setup")
    parser.add_argument("--owner-gid", type=int, help="explicit nonzero owner GID for --root-mount-setup")
    parser.add_argument("--inside", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--original-namespace", help=argparse.SUPPRESS)
    parser.add_argument("command", nargs=argparse.REMAINDER, help="optional -- /absolute/reviewed-consumer CONFIG")
    args = parser.parse_args()
    os.umask(0o077)
    if args.root_mount_setup:
        if args.prepared_roots or args.inside or args.original_namespace:
            fail("root mount-only setup cannot combine with prepared/internal namespace modes")
        if any(value is None or not 0 < value < 2**32 - 1 for value in (args.owner_uid, args.owner_gid)):
            fail("root mount-only setup requires explicit nonzero owner UID and GID")
        if os.getresuid() != (0, 0, 0):
            fail("root mount-only setup must be invoked explicitly as root; no sudo fallback")
        # UID/capability drop cannot revoke authority carried by an inherited
        # descriptor. Retain only the launcher's explicitly intended stdio.
        libc = ctypes.CDLL(None, use_errno=True)
        libc.close_range.argtypes = [ctypes.c_uint, ctypes.c_uint, ctypes.c_int]
        libc.close_range.restype = ctypes.c_int
        if libc.close_range(3, 0xffffffff, 0):
            fail("root setup could not close inherited non-stdio descriptors: " +
                 os.strerror(ctypes.get_errno()))
        config = config_file(args.config, args.owner_uid, args.owner_gid)
    else:
        if args.owner_uid is not None or args.owner_gid is not None:
            fail("owner UID/GID apply only to explicit root mount-only setup")
        if os.getuid() == 0 or os.geteuid() == 0:
            fail("root requires the explicitly authorized --root-mount-setup mode")
        config = config_file(args.config)
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if command:
        absolute(Path(command[0]))
    if args.root_mount_setup:
        root_mount_setup(config, args.installation, command, args.owner_uid, args.owner_gid)
    elif args.prepared_roots:
        if args.inside:
            fail("--prepared-roots and internal --inside are mutually exclusive")
        inside(config, args.installation, command, os.readlink("/proc/self/ns/mnt"), prepared=True)
    elif args.inside:
        if not args.original_namespace:
            fail("original namespace identity missing")
        inside(config, args.installation, command, args.original_namespace)
    else:
        if sys.platform != "linux" or os.uname().machine != "x86_64" or os.getuid() == 0:
            fail("Linux x86_64 non-root host required")
        if Path(config["root"]).exists():
            fail("root must be absent; never reset/reuse prior native history")
        # Identity-map the explicitly allocated subordinate ranges as well as
        # this account. --map-auto rebases subids to zero, which makes the host's
        # numeric /etc/subuid ranges unavailable to nested rootless keep-id OCI.
        users = f'{config["subuid_start"]}:{config["subuid_start"]}:{config["subuid_count"]}'
        groups = f'{config["subgid_start"]}:{config["subgid_start"]}:{config["subgid_count"]}'
        unshare = [config["unshare"], "--user", "--map-users=" + users,
                   "--map-groups=" + groups, "--map-current-user", "--keep-caps",
                   "--mount", "--propagation", "private", "--", sys.executable, str(Path(__file__).absolute()),
                   "--inside", "--original-namespace", os.readlink("/proc/self/ns/mnt"), "--config", str(args.config)]
        if args.installation:
            unshare += ["--installation", args.installation]
        if command:
            unshare += ["--", *command]
        os.execve(config["unshare"], unshare, {})


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError, subprocess.SubprocessError) as error:
        print("native engine qualification blocked: " + str(error), file=sys.stderr)
        sys.exit(1)
