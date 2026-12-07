#!/bin/sh
# Starts tblr for a recording. It never touches your own data: a temporary folder stands in for HOME, the
# environment is emptied and everything shown is made up.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dir=$(mktemp -d)
mkdir -p "$dir/home"
clean() { env -i HOME="$dir/home" PATH=/usr/bin:/bin TERM=xterm-256color COLORTERM=truecolor LANG=en_US.UTF-8 SHELL=/bin/sh "$@"; }
clean TBLR_HOME="$dir/tblr" TBLR_NO_KEYCHAIN=1 "$here/../target/release/tblr" demo
