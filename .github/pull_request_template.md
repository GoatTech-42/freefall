<!--
We welcome changes that help Freefall finish hard real-world tasks.
We close small edge-case fixes, including those from AI coding agents,
when they make no visible difference to users. Fill in every
section below; a check reads them when you open or edit this PR. The full rules
are in CONTRIBUTING.md under "What a PR needs". Remove keys and personal data
from everything you paste.
-->

## Agent log

<!-- Every prompt and message you sent to your AI or coding agent for this change.
     Paste it inside a fenced code block, link a gist, or add it as a file in this
     PR and name the file here. -->

## Demo video

<!-- Every PR needs one unedited video. Link a Loom or upload an MP4.
     Show your face or your whole screen throughout as you use Freefall.
     No cuts, edits or synthetic demos. Hide private data before recording.
     Before (main): Show where the workflow breaks and why it matters to the user.
     After (your branch): Show Freefall completing the same hard real-world task
     end to end in real apps or sites. Show the final result.
     Synthetic tests and toy terminal demos cannot replace this recording. -->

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

- [ ] My unedited video shows my face or my whole screen throughout, including the failure on main and Freefall completing the same task on my branch.
- [ ] One topic, no unrelated changes, and nothing in release, signing, CI or secrets.
- [ ] A test in this PR fails on main and passes here; `make ci` passes on my machine.
- [ ] Tests stay offline: fake provider, synthetic frames, no network, no real input.
- [ ] No new dependency, or it is pinned to an exact version and the reason is above.
- [ ] Safety rules hold: dry run by default, Esc twice stops everything, secure text fields are never read,
      sends, deletes, purchases, payments and credentials still ask first.
- [ ] The agent log and everything else above have no keys or personal data.
