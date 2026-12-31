#!/bin/bash
# Native Linux/macOS entry path, compatible with Apple's Bash 3.2.
set -eu
umask 077
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
PLATFORM=''
ROOT=${HOME:?HOME is required}/.local/share/critx-test-env
BOOTSTRAP=0
READ_ONLY=0
MODE=wizard
HAS_PROFILE=0
SOURCES_ROOT=''
ARGS=()
while [ "$#" -gt 0 ]; do
    case "$1" in
        --help|-h)
            printf '%s\n' 'Native setup: doctor (read-only) | wizard (guided install) | plan | apply' \
                '  Start: ./test-environments/setup-macos.sh wizard (or setup-linux.sh)' \
                '  Local tools come first; SSH and product checkouts are optional.' \
                '  --root ABSOLUTE_DIR       Dedicated private tool directory' \
                '  --managed-only            Skip reuse discovery; use a fresh isolated root' \
                '  --remote-access           Include this platform'\''s SSH setup' \
                '  --ssh-public-key-file FILE Select the controller'\''s public key on a runner' \
                '  --sources-root DIR        Optionally check existing product repositories' \
                '  --bootstrap-python        Explicitly acquire pinned uv + Python 3.14.0' \
                '  --profile FILE            Replay data, never approval' \
                '  --report NEW_DIRECTORY    Save private HTML/JSON diagnostics' \
                '  --verbose                 Show full diagnostic details' \
                '  --approve ACTION          Approve a named apply action; repeat as needed'
            if [ "$PLATFORM" = linux ]; then
                printf '%s\n' '  --check-remotes           Opt into strict read-only SSH probes' \
                    '  --remote-target mac|windows|both  Select the runner to check' \
                    '  --ssh-identity-file FILE  Select an existing controller private identity' \
                    '  --key-no-passphrase       Explicit opt-in for an unencrypted new controller key'
            fi
            printf '%s\n' 'Without Python >=3.11, interactive wizard offers a reviewed private bootstrap.' \
                'doctor/plan never download or install anything.'
            exit 0 ;;
        --platform) [ "$#" -ge 2 ] || exit 2; PLATFORM=$2; shift 2 ;;
        --root) [ "$#" -ge 2 ] || exit 2; ROOT=$2; ARGS+=("$1" "$2"); shift 2 ;;
        --root=*) ROOT=${1#*=}; ARGS+=("$1"); shift ;;
        --profile) [ "$#" -ge 2 ] || exit 2; HAS_PROFILE=1; ARGS+=("$1" "$2"); shift 2 ;;
        --profile=*) HAS_PROFILE=1; ARGS+=("$1"); shift ;;
        --sources-root) [ "$#" -ge 2 ] || exit 2; SOURCES_ROOT=$2; ARGS+=("$1" "$2"); shift 2 ;;
        --sources-root=*) SOURCES_ROOT=${1#*=}; ARGS+=("$1"); shift ;;
        --report|--approve|--role|--mac-user|--mac-host|--windows-user|--windows-host|--windows-port|--ssh-public-key-file|--ssh-source-cidr|--ssh-identity-file|--remote-target)
            [ "$#" -ge 2 ] || exit 2; ARGS+=("$1" "$2"); shift 2 ;;
        --bootstrap-python) BOOTSTRAP=1; shift ;;
        doctor|plan|--doctor) READ_ONLY=1; MODE=$1; ARGS+=("$1"); shift ;;
        wizard|apply) MODE=$1; ARGS+=("$1"); shift ;;
        *) ARGS+=("$1"); shift ;;
    esac
done
case "$(uname -s)" in Linux) ACTUAL=linux ;; Darwin) ACTUAL=macos ;; *) echo 'Use the native Windows PowerShell wizard.' >&2; exit 2 ;; esac
[ "$ACTUAL" = "$PLATFORM" ] || { echo 'Wizard does not match this native OS.' >&2; exit 2; }
case "$PLATFORM" in linux) ROLE=orchestrator ;; macos) ROLE=macos-runner ;; esac
# Keep argv nonempty under Apple's Bash 3.2 nounset behavior.
ARGS+=(--role "$ROLE")
case "$ROOT" in /*) ;; *) echo '--root must be absolute.' >&2; exit 2 ;; esac
if [ "$ROOT" = / ] || [ "$ROOT" = "$HOME" ] || [[ "$ROOT" =~ [[:cntrl:]] ]] || [[ "/$ROOT/" == *"/../"* ]]; then
    echo 'Select a dedicated absolute private tool root without traversal/control characters.' >&2; exit 2
fi
if [ "$BOOTSTRAP" -eq 1 ] && [ "$HAS_PROFILE" -eq 1 ]; then
    echo 'Bootstrap the launcher separately, then replay the recipe; no profile is interpreted before a trusted Python exists.' >&2
    exit 2
fi
IFS=/ read -r -a ROOT_PARTS <<< "$ROOT"
NORMALIZED=''
for part in "${ROOT_PARTS[@]}"; do
    [ -z "$part" ] || [ "$part" = . ] || NORMALIZED="$NORMALIZED/$part"
done
ROOT=${NORMALIZED:-/}
SOURCE_PARENT=$(dirname -- "$HERE")
case "$ROOT/" in "$HOME/"|/|"$SOURCE_PARENT/"*) echo 'Select a dedicated root outside home/filesystem/source roots.' >&2; exit 2 ;; esac
case "$HERE/" in "$ROOT/"*) echo 'A source ancestor cannot be a tool root.' >&2; exit 2 ;; esac
if [ -n "$SOURCES_ROOT" ]; then
    case "$SOURCES_ROOT" in /*) ;; *) echo 'Source root must be absolute.' >&2; exit 2 ;; esac
    [[ "/$SOURCES_ROOT/" != *"/../"* ]] && [[ ! "$SOURCES_ROOT" =~ [[:cntrl:]] ]] || { echo 'Unsafe source root.' >&2; exit 2; }
    IFS=/ read -r -a SOURCE_PARTS <<< "$SOURCES_ROOT"
    SOURCE_NORMALIZED=''
    for part in "${SOURCE_PARTS[@]}"; do [ -z "$part" ] || [ "$part" = . ] || SOURCE_NORMALIZED="$SOURCE_NORMALIZED/$part"; done
    if [ -d "${SOURCE_NORMALIZED:-/}" ]; then
        SOURCE_NORMALIZED=$(CDPATH='' cd -P -- "${SOURCE_NORMALIZED:-/}" && pwd -P)
        SOURCE_NORMALIZED=${SOURCE_NORMALIZED%/}
    else
        SOURCE_CURSOR=${SOURCE_NORMALIZED:-/}
        while [ "$SOURCE_CURSOR" != / ]; do
            [ ! -L "$SOURCE_CURSOR" ] || { echo 'Source alias is unresolved; use an existing physical source directory or omit --sources-root until checkout.' >&2; exit 2; }
            SOURCE_CURSOR=$(dirname -- "$SOURCE_CURSOR")
        done
    fi
    [[ ! "$SOURCE_NORMALIZED" =~ [[:cntrl:]] ]] || { echo 'Unsafe resolved source path.' >&2; exit 2; }
    case "$ROOT/" in "$SOURCE_NORMALIZED/"*) echo 'Select a tool root outside the declared product sources, including for an existing launcher.' >&2; exit 2 ;; esac
fi
digest() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d ' ' -f 1
    else echo 'A SHA-256 utility is required before launching a managed interpreter.' >&2; return 2
    fi
}
if [ -e "$ROOT/launcher.tsv" ]; then
    [ ! -L "$ROOT/launcher.tsv" ] && [ "$(wc -c < "$ROOT/launcher.tsv")" -le 8192 ] && [ "$(wc -l < "$ROOT/launcher.tsv")" -eq 1 ] || { echo 'Unsafe launcher identity.' >&2; exit 2; }
    IFS=$'\t' read -r MAGIC TARGET FIRST SECOND THIRD FOURTH EXTRA < "$ROOT/launcher.tsv"
    case "$(uname -m)" in x86_64|amd64) NATIVE=x86_64 ;; arm64|aarch64) NATIVE=aarch64 ;; *) exit 2 ;; esac
    [ "$TARGET" = "$PLATFORM-$NATIVE" ] && [ -z "$EXTRA" ] || { echo 'Launcher platform/format mismatch.' >&2; exit 2; }
    UV_HASH=$FIRST
    case "$MAGIC" in
        critx.setup-launcher/1)
            PIN=''
            while IFS=$'\t' read -r key _url hash _bytes _member; do [ "$key" != "$TARGET" ] || PIN=$hash; done < "$HERE/bootstrap-assets.tsv"
            [ "$PIN" = "$SECOND" ] && [[ "$FOURTH" =~ ^python/[A-Za-z0-9._+/-]+$ ]] && [[ "/$FOURTH/" != *"/../"* ]] || { echo 'Invalid private launcher binding.' >&2; exit 2; }
            PY_HASH=$THIRD; UV_PATH="$ROOT/bin/uv"; PY_PATH="$ROOT/$FOURTH" ;;
        critx.setup-launcher/2)
            PY_HASH=$SECOND; UV_PATH=$THIRD; PY_PATH=$FOURTH
            for executable in "$UV_PATH" "$PY_PATH"; do
                case "$executable" in /*) ;; *) echo 'Reused launcher paths must be absolute.' >&2; exit 2 ;; esac
                [[ ! "$executable" =~ [[:cntrl:]] ]] && [[ "/$executable/" != *"/../"* ]] || { echo 'Unsafe reused launcher path.' >&2; exit 2; }
            done ;;
        *) echo 'Unsupported launcher format.' >&2; exit 2 ;;
    esac
    [[ "$UV_HASH" =~ ^[0-9a-f]{64}$ ]] && [[ "$PY_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo 'Malformed launcher fingerprint.' >&2; exit 2; }
    for managed in "$UV_PATH" "$PY_PATH" "$ROOT/launcher.tsv"; do
        cursor=$managed
        while [ "$cursor" != / ]; do
            [ ! -L "$cursor" ] || { echo 'Linked managed launcher path refused.' >&2; exit 2; }
            if [ -e "$cursor" ]; then
                if [ "$PLATFORM" = macos ]; then OWNER=$(stat -f '%u' "$cursor"); PERMS=$(stat -f '%Lp' "$cursor")
                else OWNER=$(stat -c '%u' "$cursor"); PERMS=$(stat -c '%a' "$cursor"); fi
                [ "$OWNER" = 0 ] || [ "$OWNER" = "$(id -u)" ] || { echo 'Untrusted launcher ancestry owner.' >&2; exit 2; }
                if [ "$((8#$PERMS & 022))" -ne 0 ] && [ "$((8#$PERMS & 01000))" -eq 0 ]; then echo 'Writable launcher ancestry refused.' >&2; exit 2; fi
            fi
            cursor=$(dirname -- "$cursor")
        done
    done
    [ -f "$UV_PATH" ] && [ -f "$PY_PATH" ] && [ -x "$PY_PATH" ] || { echo 'Admitted launcher files are unavailable.' >&2; exit 2; }
    [ "$(digest "$UV_PATH")" = "$UV_HASH" ] && [ "$(digest "$PY_PATH")" = "$PY_HASH" ] || { echo 'Admitted launcher bytes changed; nothing was executed. Inspect with a separate trusted Python or choose a new profile root.' >&2; exit 2; }
    [ "$BOOTSTRAP" -eq 0 ] || [ "$READ_ONLY" -eq 0 ] || { echo 'Separate bootstrap approval from doctor/plan.' >&2; exit 2; }
    exec "$PY_PATH" -I -B "$HERE/setup.py" "${ARGS[@]}"
fi
PYTHON=''
PYTHON_NATIVE=$(uname -m)
PYTHON_CANDIDATES=("$(command -v python3 || true)" "$(command -v python || true)")
MISE_ROOT=${MISE_DATA_DIR:-"$HOME/.local/share/mise"}
for candidate in "$MISE_ROOT"/installs/python/3.14*/bin/python3 "$MISE_ROOT"/installs/python/3.13*/bin/python3 "$MISE_ROOT"/installs/python/3.12*/bin/python3 "$MISE_ROOT"/installs/python/3.11*/bin/python3; do
    [ "${#PYTHON_CANDIDATES[@]}" -lt 10 ] || break
    [ ! -x "$candidate" ] || PYTHON_CANDIDATES+=("$candidate")
done
if [ "$PLATFORM" = macos ]; then
    PYTHON_CANDIDATES+=(/opt/homebrew/bin/python3 /usr/local/bin/python3 /opt/homebrew/opt/python@3.14/libexec/bin/python3 /usr/local/opt/python@3.14/libexec/bin/python3 /Library/Frameworks/Python.framework/Versions/3.14/bin/python3)
fi
for LOCATION in "${PYTHON_CANDIDATES[@]}"; do
    [ -n "$LOCATION" ] && [ -x "$LOCATION" ] || continue
    case "$LOCATION" in "$ROOT"/*|*/mise/shims/*|*/.asdf/shims/*|*/.pyenv/shims/*) continue ;; esac
    if "$LOCATION" -I -B -S -c 'import platform,sys; a=lambda s: {"arm64":"aarch64","amd64":"x86_64"}.get(s.lower(),s.lower()); raise SystemExit(not(sys.version_info >= (3,11) and sys.platform == {"linux":"linux","macos":"darwin"}[sys.argv[1]] and a(platform.machine()) == a(sys.argv[2])))' "$PLATFORM" "$PYTHON_NATIVE" >/dev/null 2>&1; then
        PYTHON=$LOCATION
        break
    fi
done
if [ "$BOOTSTRAP" -eq 0 ] && [ -n "$PYTHON" ]; then
    exec "$PYTHON" -I -B "$HERE/setup.py" "${ARGS[@]}"
fi
if [ "$BOOTSTRAP" -eq 0 ]; then
    printf '%s\n' 'Python >=3.11 is needed to run the wizard; no launcher was found.' >&2
    if [ "$MODE" = wizard ] && [ "$READ_ONLY" -eq 0 ] && [ "$HAS_PROFILE" -eq 0 ] && [ -t 0 ] && [ -t 1 ]; then
        printf 'Bootstrap pinned uv 0.13.8 and Python 3.14.0 in %s?\n' "$ROOT" >&2
        printf '%s\n' 'Verified vendor downloads; no system Python or shell startup changes. Other tools need separate approval.' >&2
        read -r -p 'Download these two tools and continue? [y/N]: ' ANSWER
        case "$ANSWER" in y|Y|yes|YES) BOOTSTRAP=1 ;; esac
    fi
    if [ "$BOOTSTRAP" -eq 0 ]; then
        printf '%s\n' 'Nothing was installed. To approve only the private launcher bootstrap, run:' >&2
        printf '  bash "%s/setup-%s.sh" --root "%s" --bootstrap-python\n' "$HERE" "$PLATFORM" "$ROOT" >&2
        printf '%s\n' 'Bootstrap separately before replaying a --profile. Then run wizard to install the remaining tools.' >&2
        uname -sm >&2
        df -Pk "$HOME" >&2
        exit 2
    fi
fi
[ "$READ_ONLY" -eq 0 ] || { echo 'doctor/plan cannot bootstrap. Run a separately approved --bootstrap-python invocation.' >&2; exit 2; }
[ "$(id -u)" != 0 ] || { echo 'Run as your dedicated ordinary test account, not root/sudo.' >&2; exit 2; }
for command in curl tar mktemp chmod mkdir mv cmp; do
    command -v "$command" >/dev/null 2>&1 || { echo "Missing $command. Install curl, tar and core utilities using the native OS package manager first." >&2; exit 2; }
done
if [ "$PLATFORM" = macos ] && [ "$(/usr/sbin/sysctl -in sysctl.proc_translated 2>/dev/null || true)" = 1 ]; then
    echo 'Use a native Apple Silicon terminal/runtime before bootstrapping; Rosetta is a separate lane.' >&2
    exit 2
fi
case "$(uname -m)" in x86_64|amd64) ARCH=x86_64 ;; arm64|aarch64) ARCH=aarch64 ;; *) echo 'Unsupported architecture.' >&2; exit 2 ;; esac
KEY=$PLATFORM-$ARCH
URL=''; SHA=''; BYTES=''; MEMBER=''
while IFS=$'\t' read -r key url hash bytes member; do
    if [ "$key" = "$KEY" ]; then URL=$url; SHA=$hash; BYTES=$bytes; MEMBER=$member; fi
done < "$HERE/bootstrap-assets.tsv"
[[ "$URL" == https://github.com/astral-sh/uv/releases/download/0.13.8/* ]] && [[ "$SHA" =~ ^[0-9a-f]{64}$ ]] && [[ "$BYTES" =~ ^[0-9]+$ ]] && [[ "$MEMBER" == uv-*/uv ]] || { echo 'Unsupported or malformed pinned bootstrap asset.' >&2; exit 2; }
PARENT=$ROOT
while :; do
    [ ! -L "$PARENT" ] || { echo 'Symlink ancestry is refused for bootstrap.' >&2; exit 2; }
    if [ -e "$PARENT" ]; then
        if [ "$PLATFORM" = macos ]; then
            OWNER=$(stat -f '%u' "$PARENT"); PERMS=$(stat -f '%Lp' "$PARENT")
        else
            OWNER=$(stat -c '%u' "$PARENT"); PERMS=$(stat -c '%a' "$PARENT")
        fi
        [ "$OWNER" = 0 ] || [ "$OWNER" = "$(id -u)" ] || { echo 'Untrusted bootstrap ancestry owner.' >&2; exit 2; }
        if [ "$((8#$PERMS & 022))" -ne 0 ] && [ "$((8#$PERMS & 01000))" -eq 0 ]; then
            echo 'Bootstrap ancestry is writable by another account.' >&2; exit 2
        fi
    fi
    [ "$PARENT" != / ] || break
    PARENT=$(dirname -- "$PARENT")
done
if [ -e "$ROOT" ]; then
    [ -d "$ROOT" ] && [ -O "$ROOT" ] || { echo 'Existing root is not your directory.' >&2; exit 2; }
    if [ "$PLATFORM" = macos ]; then MODE=$(stat -f '%Lp' "$ROOT"); else MODE=$(stat -c '%a' "$ROOT"); fi
    [ "$((8#$MODE & 077))" -eq 0 ] || { echo 'Existing tool root must be private (0700).' >&2; exit 2; }
    shopt -s nullglob dotglob
    CONTENTS=("$ROOT"/*)
    shopt -u nullglob dotglob
    if [ "${#CONTENTS[@]}" -ne 0 ] && [ ! -f "$ROOT/.critx-test-environment.json" ] && [ ! -f "$ROOT/bootstrap-receipt.json" ]; then
        echo 'Nonempty unrecognized root refused. Select a new dedicated directory.' >&2; exit 2
    fi
fi
mkdir -p "$ROOT"
[ ! -e "$ROOT/.wizard-lock" ] || { echo 'A setup action owns this root; no bootstrap started.' >&2; exit 2; }
mkdir "$ROOT/.bootstrap-lock" 2>/dev/null || { echo 'Bootstrap lock exists. Reconcile prior work before explicitly removing a stale lock.' >&2; exit 2; }
[ ! -e "$ROOT/.wizard-lock" ] || { rmdir "$ROOT/.bootstrap-lock"; echo 'Setup acquired the root concurrently; bootstrap did not start.' >&2; exit 2; }
TEMP=$(mktemp -d "$ROOT/.bootstrap-work.XXXXXXXX")
cleanup() {
    status=$?
    rm -rf -- "$TEMP"
    if [ "$status" -eq 0 ]; then rmdir "$ROOT/.bootstrap-lock"; else echo "Bootstrap incomplete; inspect $ROOT before removing .bootstrap-lock and retrying." >&2; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
printf 'Downloading pinned uv 0.13.8 (%s bytes) for %s.\n' "$BYTES" "$KEY" >&2
curl --fail --location --proto '=https' --proto-redir '=https' --tlsv1.2 --connect-timeout 20 --max-time 600 --max-filesize "$BYTES" --output "$TEMP/uv.tar.gz" "$URL"
[ "$(wc -c < "$TEMP/uv.tar.gz" | tr -d ' ')" = "$BYTES" ] && [ "$(digest "$TEMP/uv.tar.gz")" = "$SHA" ] || { echo 'Bootstrap archive byte binding mismatch.' >&2; exit 2; }
tar -xOf "$TEMP/uv.tar.gz" "$MEMBER" > "$TEMP/uv"
chmod 700 "$TEMP/uv"
UV_SHA=$(digest "$TEMP/uv")
mkdir -p "$ROOT/bin"
[ ! -L "$ROOT/bin" ] && [ ! -L "$ROOT/bin/uv" ] || { echo 'Linked executable destination refused.' >&2; exit 2; }
if [ -e "$ROOT/bin/uv" ]; then
    [ "$(digest "$ROOT/bin/uv")" = "$UV_SHA" ] || { echo 'Different existing uv executable was not replaced.' >&2; exit 2; }
else
    mv "$TEMP/uv" "$ROOT/bin/uv"
fi
printf '{"format":"critx.setup-bootstrap/1","platform":"%s","uv_sha256":"%s","uv_archive_sha256":"%s","python_version":"3.14.0"}\n' "$KEY" "$UV_SHA" "$SHA" > "$TEMP/bootstrap-receipt.json"
[ ! -L "$ROOT/bootstrap-receipt.json" ] || { echo 'Linked bootstrap receipt refused.' >&2; exit 2; }
if [ -e "$ROOT/bootstrap-receipt.json" ]; then
    cmp -s "$TEMP/bootstrap-receipt.json" "$ROOT/bootstrap-receipt.json" || { echo 'Existing bootstrap receipt differs; select a fresh root.' >&2; exit 2; }
else
    mv "$TEMP/bootstrap-receipt.json" "$ROOT/bootstrap-receipt.json"
fi
[ -z "${UV_PYTHON_DOWNLOADS_JSON_URL:-}" ] || { echo 'Clear custom UV_PYTHON_DOWNLOADS_JSON_URL before pinned bootstrap.' >&2; exit 2; }
for destination in "$ROOT/python" "$ROOT/cache" "$ROOT/cache/uv"; do
    cursor=$destination
    while [ "$cursor" != "$ROOT" ]; do
        [ ! -L "$cursor" ] || { echo 'Linked installer destination refused before installation.' >&2; exit 2; }
        cursor=$(dirname -- "$cursor")
    done
done
if [ -d "$ROOT/python" ]; then
    shopt -s nullglob dotglob
    PYTHON_CONTENTS=("$ROOT/python"/*)
    shopt -u nullglob dotglob
    [ "${#PYTHON_CONTENTS[@]}" -eq 0 ] || { echo 'Unbound/partial Python state exists; inspect it or select a fresh root before installation.' >&2; exit 2; }
fi
export UV_PYTHON_INSTALL_DIR="$ROOT/python" UV_CACHE_DIR="$ROOT/cache/uv" UV_NO_CONFIG=1 UV_PYTHON_DOWNLOADS=manual
"$ROOT/bin/uv" python install 3.14.0 --no-bin --no-progress
PYTHON=$("$ROOT/bin/uv" python find --managed-python --offline 3.14.0)
case "$PYTHON" in "$ROOT"/python/*) ;; *) echo 'Managed Python escaped the selected root.' >&2; exit 2 ;; esac
"$PYTHON" -I -c 'import sys; raise SystemExit(sys.version_info[:3] != (3,14,0))'
"$PYTHON" -I -B -c 'import sys; from pathlib import Path; sys.path.insert(0,sys.argv[1]); from environment_core import Context,default_profile; import environment_tools as tools; c=Context(default_profile(sys.argv[2]),Path(sys.argv[1])/"setup.py"); c.approved=True; tools.write_launcher(c,c.root/"bin/uv",Path(sys.executable))' "$HERE" "$ROOT"
rmdir "$ROOT/.bootstrap-lock"
trap - EXIT INT TERM
rm -rf -- "$TEMP"
exec "$PYTHON" -I -B "$HERE/setup.py" "${ARGS[@]}" --root "$ROOT"
