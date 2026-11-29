#!/bin/sh
# Build tests/ui_headless.rs and run it in a private headless tessel-wc (one output).
HERE=$(cd "$(dirname "$0")" && pwd)
PKG=tessel-prompt OUTPUTS=1 exec "$HERE/../../theme/tests/run_headless.sh"
