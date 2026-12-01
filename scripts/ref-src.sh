#!/bin/sh
# Print the path of the official Ente source clone (read-only reference; AGENTS.md "Parity").
# Set once per machine, either as ENTE_REF_SRC in the environment or as `ENTE_REF_SRC = "<path>"`
# under [env] in the main checkout's gitignored .cargo/local.toml. Works from any git worktree.
set -eu
p="${ENTE_REF_SRC:-}"
if [ -z "$p" ]; then
  # Candidate checkouts, in order: this one, the main worktree, the parent of the shared git dir.
  # (With --separate-git-dir, git reports the git dir as the main worktree, so no single query works.)
  here=$(git rev-parse --show-toplevel 2>/dev/null) || { echo "ref-src: not inside a git checkout" >&2; exit 1; }
  main=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
  common=$(git rev-parse --path-format=absolute --git-common-dir)
  for dir in "$here" "$main" "$(dirname "$common")"; do
    cfg="$dir/.cargo/local.toml"
    [ -f "$cfg" ] || continue
    # A real TOML parse (python3 is already required by guardrails), so quoting, indentation and
    # Cargo's `{ value = "..." }` form all work.
    # -I: isolated mode, so a tomllib.py planted in the checkout can't be imported.
    p=$(python3 -I -c 'import sys, tomllib
import os
v = tomllib.load(open(sys.argv[1], "rb")).get("env", {}).get("ENTE_REF_SRC", "")
if isinstance(v, dict):
    # Cargo: relative = true resolves against the directory that contains .cargo/.
    rel, v = v.get("relative", False), v.get("value", "")
    if rel and v:
        # No normpath: it would collapse ".." across a symlink. Let the filesystem resolve it.
        v = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(sys.argv[1]))), v)
print(v)' "$cfg" 2>/dev/null) \
      || { echo "ref-src: cannot parse $cfg" >&2; exit 1; }
    if [ -n "$p" ]; then break; fi
  done
fi
if [ -z "$p" ] || [ ! -d "$p/web" ]; then
  echo "ref-src: set ENTE_REF_SRC (environment, or [env] in the main checkout's .cargo/local.toml) to a clone of ente-io/ente" >&2
  exit 1
fi
printf '%s\n' "$p"
