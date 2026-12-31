#!/bin/bash
# Create a hidden, standard macOS account that the Linux controller uses for native tests,
# so test rounds run over SSH beside the personal login without touching it.
#
# Run from tools/ in the Workflow checkout, using your own administrator account on the Mac:
#   bash test-environments/setup-macos-runner-account.sh            # create/repair + install tools
#   bash test-environments/setup-macos-runner-account.sh check      # read-only status
#   bash test-environments/setup-macos-runner-account.sh remove-personal-key
#       # after the controller uses the new account: drop the controller key from your own account
#
# Options: --account NAME (default critx-test), --controller-key FILE (public key; default: the
# single `critx-controller` line already in your ~/.ssh/authorized_keys).
#
# Shows a short summary and asks once (Enter = yes, n = stop); sudo asks for your password once.
# Full output goes to ~/Library/Logs/critx-runner-account-*.log. Keep compatible with Bash 3.2.
set -eu
umask 077
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
ACCOUNT=critx-test
KEY_FILE=''
MODE=setup
while [ "$#" -gt 0 ]; do
    case "$1" in
        check|setup|remove-personal-key) MODE=$1; shift ;;
        --account) [ "$#" -ge 2 ] || exit 2; ACCOUNT=$2; shift 2 ;;
        --controller-key) [ "$#" -ge 2 ] || exit 2; KEY_FILE=$2; shift 2 ;;
        -h|--help) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "Unknown argument: $1" >&2; exit 2 ;;
    esac
done

[ "$(uname -s)" = Darwin ] || { echo 'Run this on the Mac.' >&2; exit 2; }
[ "$(id -u)" != 0 ] || { echo 'Run from your own account, not with sudo; it asks for sudo itself.' >&2; exit 2; }
[[ "$ACCOUNT" =~ ^[a-z_][a-z0-9_-]{0,30}$ ]] || { echo 'Account name must be a short lowercase POSIX name.' >&2; exit 2; }
[ "$ACCOUNT" != "$(id -un)" ] || { echo 'Choose a test account other than your own.' >&2; exit 2; }
HOME_DIR=/Users/$ACCOUNT
LOG="$HOME/Library/Logs/critx-runner-account-$(date +%Y%m%d-%H%M%S).log"
mkdir -p "$HOME/Library/Logs"
: > "$LOG"
say() { printf '%s\n' "$*"; printf '%s\n' "$*" >> "$LOG"; }
run() { "$@" >> "$LOG" 2>&1; }
fail() { say "Stopped: $*"; say "Details: $LOG"; exit 1; }
confirm() {
    printf '%s [Enter = yes, n = stop] ' "$1"
    read -r answer </dev/tty || answer=n
    case "$answer" in '') ;; *) say 'Stopped; nothing more was changed.'; exit 1 ;; esac
}
fingerprint() { /usr/bin/ssh-keygen -lf "$1" -E sha256 2>/dev/null | awk '{print $2}'; }
account_exists() { /usr/bin/dscl . -read "/Users/$ACCOUNT" UniqueID >/dev/null 2>&1; }
is_admin() { /usr/sbin/dseditgroup -o checkmember -m "$ACCOUNT" admin 2>/dev/null | grep -q '^yes'; }
ssh_restricted() { /usr/bin/dscl . -read /Groups/com.apple.access_ssh >/dev/null 2>&1; }
ssh_allowed() { ! ssh_restricted || /usr/sbin/dseditgroup -o checkmember -m "$ACCOUNT" com.apple.access_ssh 2>/dev/null | grep -q '^yes'; }
as_account() {
    (cd / && sudo -H -u "$ACCOUNT" /usr/bin/env -i HOME="$HOME_DIR" USER="$ACCOUNT" LOGNAME="$ACCOUNT" SHELL=/bin/zsh \
        PATH=/usr/bin:/bin:/usr/sbin:/sbin LANG=en_US.UTF-8 "$@")
}

# The controller's public key: an explicit file, or the one `critx-controller` line already admitted here.
TMP=$(mktemp -d)
trap 'rm -rf -- "$TMP"' EXIT
if [ -n "$KEY_FILE" ]; then
    [ -f "$KEY_FILE" ] || fail "no such public key file: $KEY_FILE"
    grep -q 'PRIVATE KEY' "$KEY_FILE" && fail 'that is a private key; supply only the .pub file'
    grep -E '^(ssh-ed25519|ecdsa-|ssh-rsa) ' "$KEY_FILE" | head -1 > "$TMP/key.pub"
elif [ -f "$HOME/.ssh/authorized_keys" ]; then
    grep -E '(^|[[:space:]])(ssh-ed25519|ecdsa-[^ ]+|ssh-rsa) [A-Za-z0-9+/=]+ critx-controller([[:space:]]|$)' "$HOME/.ssh/authorized_keys" > "$TMP/key.pub" || true
fi
KEYS=$(grep -c . "$TMP/key.pub" 2>/dev/null || true)
FP=''
if [ "$MODE" != check ]; then
    [ "$KEYS" = 1 ] || fail "found $KEYS controller key line(s); pass the controller's public key with --controller-key FILE"
fi
if [ "$KEYS" = 1 ]; then
    # authorized_keys options (if any) stay with the key; fingerprint only the key itself.
    sed -E 's/^.*((ssh-ed25519|ecdsa-[^ ]+|ssh-rsa) [A-Za-z0-9+\/=]+).*$/\1/' "$TMP/key.pub" > "$TMP/bare.pub"
    FP=$(fingerprint "$TMP/bare.pub")
    [ -n "$FP" ] || fail 'the controller key line is not a valid public key'
fi

status() {
    local exists=no hidden=no admin=no allowed=no key=no tools=unknown
    if account_exists; then
        exists=yes
        [ "$(/usr/bin/dscl . -read "/Users/$ACCOUNT" IsHidden 2>/dev/null | awk '{print $2}')" = 1 ] && hidden=yes
        is_admin && admin=yes
        ssh_allowed && allowed=yes
        if [ -n "$FP" ] && sudo -n test -f "$HOME_DIR/.ssh/authorized_keys" 2>/dev/null; then
            sudo -n grep -q "$(awk '{print $2}' "$TMP/bare.pub")" "$HOME_DIR/.ssh/authorized_keys" 2>/dev/null && key=yes
        fi
        sudo -n test -f "$HOME_DIR/.local/share/critx-test-env/activate.sh" 2>/dev/null && tools=installed
    fi
    say "Account $ACCOUNT: exists=$exists hidden=$hidden admin=$admin ssh_allowed=$allowed controller_key=$key tools=$tools"
}

if [ "$MODE" = check ]; then
    sudo -v
    status
    exit 0
fi

if [ "$MODE" = remove-personal-key ]; then
    [ -f "$HOME/.ssh/authorized_keys" ] || { say 'No personal authorized_keys; nothing to remove.'; exit 0; }
    sudo -v
    account_exists && sudo -n grep -q "$(awk '{print $2}' "$TMP/bare.pub")" "$HOME_DIR/.ssh/authorized_keys" 2>/dev/null \
        || fail "$ACCOUNT does not hold the controller key yet; run the setup first"
    say "Remove the controller key $FP from $(id -un)'s ~/.ssh/authorized_keys?"
    say "The controller then reaches this Mac only as $ACCOUNT. A backup is kept beside the file."
    confirm 'Remove it?'
    cp -p "$HOME/.ssh/authorized_keys" "$HOME/.ssh/authorized_keys.critx-backup-$(date +%Y%m%d-%H%M%S)"
    grep -v -F "$(awk '{print $2}' "$TMP/bare.pub")" "$HOME/.ssh/authorized_keys" > "$TMP/authorized_keys" || true
    cat "$TMP/authorized_keys" > "$HOME/.ssh/authorized_keys"
    say "Removed. Your account no longer admits the controller key."
    exit 0
fi

# setup
/usr/bin/xcode-select -p >/dev/null 2>&1 || fail 'Apple Command Line Tools are missing; run xcode-select --install first'
say "Set up the macOS test runner account (log: $LOG)"
say "  account      $ACCOUNT: standard (not admin), hidden from the login window, home $HOME_DIR,"
say "               random password that nobody keeps; access by SSH key only"
say "  SSH          $(if ssh_restricted; then echo "Remote Login is limited to listed users: $ACCOUNT is added"; else echo 'Remote Login admits all users; nothing to change'; fi)"
say "  key          controller $FP into $HOME_DIR/.ssh/authorized_keys"
say "  tools        uv, Python 3.14.0, Rust, nextest, Node into $HOME_DIR/.local/share/critx-test-env"
say "               (pinned downloads, about 1-2 GB; your own account and tools are not changed)"
account_exists && say "  note         $ACCOUNT already exists; missing parts are added, nothing is replaced"
confirm 'Proceed?'
sudo -v || fail 'administrator authentication failed'
# Keep the sudo timestamp fresh during the tool installation.
( while kill -0 $$ 2>/dev/null; do sudo -n -v 2>/dev/null; sleep 50; done ) &

if ! account_exists; then
    PASSWORD=$(LC_ALL=C tr -dc 'A-Za-z0-9' < /dev/urandom | head -c 40)
    run sudo /usr/sbin/sysadminctl -addUser "$ACCOUNT" -fullName 'CritX test runner' -shell /bin/zsh \
        -home "$HOME_DIR" -password "$PASSWORD" || fail 'could not create the account'
    PASSWORD=''
    account_exists || fail 'the account was not created'
    say "created  $ACCOUNT"
fi
is_admin && fail "$ACCOUNT is an administrator; use a standard account"
[ -d "$HOME_DIR" ] || run sudo /usr/sbin/createhomedir -c -u "$ACCOUNT" || true
[ -d "$HOME_DIR" ] || fail "no home directory $HOME_DIR"
run sudo /usr/bin/dscl . -create "/Users/$ACCOUNT" IsHidden 1
say "hidden   $ACCOUNT"
if ! ssh_allowed; then
    run sudo /usr/sbin/dseditgroup -o edit -a "$ACCOUNT" -t user com.apple.access_ssh || fail 'could not allow the account for Remote Login'
fi
ssh_allowed || fail 'the account is still not allowed for Remote Login'
say "ssh      allowed"

GROUP=$(id -gn "$ACCOUNT")
run sudo /usr/bin/install -d -m 700 -o "$ACCOUNT" -g "$GROUP" "$HOME_DIR/.ssh"
KEYBODY=$(awk '{print $2}' "$TMP/bare.pub")
if ! sudo test -f "$HOME_DIR/.ssh/authorized_keys" || ! sudo grep -q -F "$KEYBODY" "$HOME_DIR/.ssh/authorized_keys"; then
    { sudo cat "$HOME_DIR/.ssh/authorized_keys" 2>/dev/null || true; cat "$TMP/key.pub"; } > "$TMP/authorized_keys"
    run sudo /usr/bin/install -m 600 -o "$ACCOUNT" -g "$GROUP" "$TMP/authorized_keys" "$HOME_DIR/.ssh/authorized_keys"
fi
say "key      $FP installed"

# The wizard runs as the account from a private copy (the personal checkout is not readable there).
SETUP="$HOME_DIR/.critx-setup/test-environments"
run sudo rm -rf "$HOME_DIR/.critx-setup"
run sudo /usr/bin/install -d -m 700 -o "$ACCOUNT" -g "$GROUP" "$HOME_DIR/.critx-setup"
run sudo /usr/bin/ditto "$HERE" "$SETUP"
run sudo /usr/sbin/chown -R "$ACCOUNT:$GROUP" "$HOME_DIR/.critx-setup"
run sudo find "$SETUP" -name __pycache__ -prune -exec rm -rf {} +
say "tools    installing as $ACCOUNT (several minutes)..."
TOOLS_ARGS="--approve uv --approve python --approve rust --approve nextest --approve node --approve activate"
if as_account /usr/bin/test -f "$HOME_DIR/.local/share/critx-test-env/launcher.tsv"; then
    # A repeated run resumes the account's own root; discovery sees only that account's tools.
    # shellcheck disable=SC2086
    as_account /bin/bash "$SETUP/setup-macos.sh" apply $TOOLS_ARGS >> "$LOG" 2>&1 || fail 'tool installation did not complete'
else
    # shellcheck disable=SC2086
    as_account /bin/bash "$SETUP/setup-macos.sh" --bootstrap-python apply --managed-only $TOOLS_ARGS >> "$LOG" 2>&1 || fail 'tool installation did not complete'
fi
as_account /bin/bash "$SETUP/setup-macos.sh" doctor >> "$LOG" 2>&1 || true
READY=$(grep -E 'Local tools: [0-9]+/[0-9]+' "$LOG" | tail -1 | sed -E 's/.*Local tools: ([0-9]+\/[0-9]+).*/\1/')
say "tools    ${READY:-?} required checks ready"
HOSTKEY=$(fingerprint /etc/ssh/ssh_host_ed25519_key.pub)
say ''
say "Done. $ACCOUNT is ready for the controller (host key $HOSTKEY)."
say "Runner enrollment is not provided by this checkout."
say "After the controller works as $ACCOUNT: bash $0 remove-personal-key"
