# Agent protocols

Mandatory steps for implementing and reviewing agents, whatever the model. Each rule answers
a failure that reached a PR (numbers in brackets). Briefs may add model-specific rules on top;
they never relax these.

## Implementing

1. **Prove every fix.** Show the test failing before the fix and passing after. A fix you
   cannot make fail is not a fix: say so in the PR body. *(#29: a "farthest-first" fix that
   changed nothing.)*
2. **Regression scan after each fix.** List every other path the change touches (retry
   counts, timers and wakes, preemption, cancellation, idle) and add a drive-to-silence probe:
   feed the same failure or event 1,000 times and assert the machine reaches a terminal state
   or goes quiet with no armed timer. *(#29: three fix rounds each introduced a new retry or
   timer loop.)*
3. **Every exit answers once.** For each async operation, list every exit (success, error,
   deadline, retire, logout, shutdown, panic) and show each yields exactly one terminal answer.
   External input enters through the owning machine's `step`, never by writing state
   directly. *(#32: admission bypassed `auth::step`; logout raced a committed save.)*
4. **No lock across I/O, no sleeps as sync.** Test races at the *during* point (a barrier
   inside the critical step), not only before and after. *(#32.)*
5. **Test the real call site**, not a helper the production path doesn't call. *(#27, #34.)*
6. **Size claims need a graph.** Never call work unsplittable without listing the module
   dependency graph and the smallest landing order. *(#34: 1,850 lines split cleanly in three.)*
7. **UI parity in every state.** Every control the official screen shows must exist in busy,
   error and empty states too; render light and dark and look at the PNGs. *(#34: footer
   links vanished after an error.)*
8. **Finish the turn.** Never end a turn while a build or test runs; poll it to completion.
   Fix realistic Majors in one batch (AGENTS.md "Pre-PR loop"); when nothing above low priority
   remains, push and list what is left, with evidence, under **Pre-PR loop** in the PR body.

## Reviewing

1. **Mutation-verify pins.** Never claim "test X pins Y" from reading: revert or flip the
   line, run the test, report the result. Unproven pins are listed as unverified. *(#29: two
   independent reviewers both wrongly reported an eviction `Rebuild` as pinned.)*
2. **Enumerate failure paths.** For every new `Option`, enum, factory, retry or timer, walk
   failure, then retry, then recovery, and check each. *(#30: a failed custom executor fell
   back to the default pool on retry.)*
3. **Confirmed or reasoned.** Mark each finding as confirmed by a probe or reasoned from
   the code. If the build gate blocks you, keep polling rather than skipping probes.
4. **Verdict rule.** Any finding of medium severity or higher means "needs fixes". Grades:
   9–10 no medium-or-higher findings; 7–8 mediums only; 6 or lower any high.
