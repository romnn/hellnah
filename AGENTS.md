# Agent guidelines

`CLAUDE.md` is a symlink to this file, so Claude Code and Codex read the same instructions.

## What counts as a defect

hellnah answers each call with allow, ask, deny or "let the harness decide". Leaving a call to the
harness is always safe, so the errors are not equal:

- **A false allow is a defect, whatever the input.** So is a definite `no` for a fact or option
  that lets a rule allow, and any other way a command can get past a rule meant to stop it. These
  block a change and get fixed with a test.
- **A false ask or deny, or a lost definite answer, matters only on commands agents write.** On a
  construct agents do not use, such as `exit 2147483648` in dash, an inherited `BASHOPTS=lastpipe`
  or `git --exec-path x add`, it is a known limitation: note it in the pull request, and do not
  model it.
- **Make an unusual construct unknown; do not model it.** Marking it opaque, or its fact unknown,
  is one line and always sound. Model a construct only when real commands reach it, as the log-only
  mode or the corpus shows.

Apply this bar when writing code, and give it to every reviewer, adversarial reviews included: only
findings above the bar block, and the rest go into the pull request as known limitations or into an
issue.

## Documentation site

- `task docs` previews the documentation site in `docs/` (Hugo with the recto theme), and
  `task docs:build` builds it as the pages workflow does.
