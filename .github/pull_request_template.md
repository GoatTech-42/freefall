<!--
We review high-impact contributions that fix core bottlenecks in reliability,
speed, safety or task completion. Please skip small tweaks. Fill in every
section below; a check reads them when you open or edit this PR. The full rules
are in CONTRIBUTING.md under "What a PR needs". Remove keys and personal data
from everything you paste.
-->

## Agent log

<!-- Every prompt and message you sent to your AI or coding agent for this change.
     Paste it inside a fenced code block, link a gist, or add it as a file in this
     PR and name the file here. -->

## Demo video

<!-- Every code or behavior change requires a real demo video. Link a Loom or
     upload a screen recording directly to GitHub. Show the same task end to end
     before and after the change, then show the tests. For a backend fix, record
     the commands and results. Screenshots, GIFs and logs alone do not count. -->

## Before and after proof

<!-- A test that fails on main and passes on this PR, with both outputs pasted.
     The test must be part of this PR. -->

## Impact

<!-- One of these, with the raw output pasted or linked:
     - a bug: link the issue (Fixes #123) and give the repro;
     - speed: `scripts/latency_bench.py --compare main`, step p50 and p95, before and after;
     - accuracy: `scripts/e2e_suite.py`, pass count on main and on this PR;
     - safety: what could go wrong before, and why it cannot now.
     Say why it matters to people who use Freefall. -->

## Commands to reproduce

<!-- The exact commands behind every number above, in a code block, so we can rerun
     them on our own test Mac. -->

## Mac recording

<!-- Only if this touches the Mac app (app/, Swift, permissions, capture or input):
     a link to a recording of the fix on a real Mac, your macOS version and your chip
     (for example: macOS 26.2, M3). Delete this section otherwise. -->

## Checklist

- [ ] One topic, no unrelated changes, and nothing in release, signing, CI or secrets.
- [ ] A test in this PR fails on main and passes here; `make ci` passes on my machine.
- [ ] Tests stay offline: fake provider, synthetic frames, no network, no real input.
- [ ] No new dependency, or it is pinned to an exact version and the reason is above.
- [ ] Safety rules hold: dry run by default, Esc twice stops everything, secure text fields are never read,
      sends, deletes, purchases, payments and credentials still ask first.
- [ ] The agent log and everything else above have no keys or personal data.
