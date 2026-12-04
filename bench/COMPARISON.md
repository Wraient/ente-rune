# Electron v2.0.0 vs ente-rune: first-screen comparison

The earlier table has been withdrawn: it used per-process CPU accounting and
mislabelled page-cache-dependent window-map time as cold start. It does not
describe the current harness. Fresh results from the cgroup-only harness will
replace this notice; no old measurements should be quoted from this branch.

See [README.md](README.md#linux-app-comparison) for the current method,
requirements, profile-separation limits and reproduction command.
