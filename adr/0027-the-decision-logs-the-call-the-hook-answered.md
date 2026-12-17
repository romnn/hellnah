# 27. The decision logs the call as the hook answered it, and the hook never stops it

**Status:** accepted · **Date:** 2026-12-18

## Context

The hook answers the harness in a process of its own and decides in a child process (ADR 14). The
child appended the call to the log before the hook had fixed its answer, and the hook killed the
child when it gave up at its deadline. So the one process that could log the call was gone, and a
call the hook denied for taking too long left no line. On a host short of memory that is every
call that times out, and the deny asked the user to report the command, when the cause was the
host (#321).

## Decision

- The hook alone fixes the answer, and the decision alone writes the log.
- The hook relays the payload to the decision on the decision's stdin, as its length in 8 bytes
  and the payload, without reading it. The decision prints its mode, as soon as it has read the
  settings, and then its outcome: what its verdict tells, or the error that kept it from one.
- Once the hook has answered from that outcome, it sends the decision one byte. The decision then
  appends the call as it does today. An input that ends without that byte means the hook gave up:
  the decision appends the call all the same, with `timeout`, the last step it finished within the
  deadline and when it reached each.
- The hook never stops the decision, which ends itself 15 seconds after it started. The hook
  waits for the decision to end only within its own deadline, so the log is written when it
  returns on time.
- A `decision` in the log is what the decision decided, also on a timed-out call, so `replay`
  compares it as any other. The deny of a call not decided within 5 seconds says so and that a
  busy host or one short of memory can cause it, and no longer asks for the command.

## Consequences

- One line per call, written by one process, after the answer it describes.
- A decision that crashes, cannot start or runs past 15 seconds leaves no line.
- A timed-out call's line comes when its decision ends, up to 10 seconds after the deny.
- In log-only mode the line does not say whether the call went on or was denied: the decision
  cannot tell whether its mode reached the hook in time.
- A decision the hook gave up on reads its payload only if it fit the pipe or arrived before the
  hook ended; otherwise its line holds no call.

## References

- #321; ADR 14 (amends its deadline), ADR 15.
