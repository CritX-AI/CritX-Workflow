#!/bin/bash
# Keep this entry point compatible with the Bash 3.2 shipped by macOS.
set -eu
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec /bin/bash "$HERE/bootstrap.sh" --platform macos "$@"
