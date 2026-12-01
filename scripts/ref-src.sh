#!/bin/sh
# Print the path of the official Ente source clone (read-only reference; AGENTS.md "Parity").
# Set once per machine, either as ENTE_REF_SRC in the environment or as `ENTE_REF_SRC = "<path>"`
# under [env] in the main checkout's gitignored .cargo/local.toml. Works from any git worktree.
set -eu
p="${ENTE_REF_SRC:-}"
if [ -z "$p" ]; then
  common=$(git rev-parse --path-format=absolute --git-common-dir) || exit 1
  cfg="$(dirname "$common")/.cargo/local.toml"
  if [ -f "$cfg" ]; then
    p=$(sed -n 's/^ENTE_REF_SRC *= *"\(.*\)"/\1/p' "$cfg" | head -n 1)
  fi
fi
if [ -z "$p" ] || [ ! -d "$p/web" ]; then
  echo "ref-src: set ENTE_REF_SRC (environment, or [env] in the main checkout's .cargo/local.toml) to a clone of ente-io/ente" >&2
  exit 1
fi
printf '%s\n' "$p"
