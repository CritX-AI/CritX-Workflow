#!/bin/bash
# Native Linux entry point; bootstrap is explicit, doctor is read-only.
set -eu
HERE=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
exec /bin/bash "$HERE/bootstrap.sh" --platform linux "$@"
