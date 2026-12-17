# 25. Predicted effects are checked by replaying the corpus under strace

**Status:** accepted · **Date:** 2026-12-17

## Context

Rules on paths and programs judge what the engine predicts a command does: which programs it
executes and which files it changes (G1 to G4 of ADR 20). A model that misses an execution or a
change lets a call through that a rule should have stopped, and nothing in a unit test compares
a prediction with what the shell and the programs really do. The engine's own tests check the
predictions it was written to make, so they cannot find one it was never written to make.

## Decision

- A test replays commands for real and fails on any effect the engine did not predict: a few
  cases that each check one effect, and the shell cases of the example corpus in each dialect
  they name, bash and zsh.
- Two lists in the replay say where it falls short, each entry with its reason, so a green run
  means only what they leave:
  - corpus cases that cannot run faithfully in the container, which it skips;
  - effects a case is known to leave unpredicted, which it counts against: an unpredicted
    effect beyond the list fails, and so does a listed one that must occur but does not, while
    one listed as optional may be absent.
- Each replay runs offline (`--network=none`) in a fresh container built from
  `crates/hellnah-engine/replay/`. Inside, the test binary lays out the case's files, records the
  engine's predictions against that real filesystem, runs the command under `strace`, and takes
  snapshots of writable storage before and after.
- Coverage is membership: some prediction must admit each execution strace logs and each lasting
  change the snapshots show. A prediction may cover many events and none has to occur, so the
  replay checks for unpredicted effects, never for unneeded predictions.
- A prediction form the comparator cannot read is reported as unsupported, never guessed.
- The test lives in `replay::integration_tests`, which only nextest's `integration` and `ci`
  profiles run (`task test:integration`), since it needs docker and minutes. CI runs it in its
  own Linux job.

## Consequences

- A model change that drops an effect fails CI on the corpus case that has it, before an agent's
  command does.
- The replay covers only what the corpus and its own cases run, minus the skipped cases, and only
  on Linux, where strace and the container exist. A program's effects in commands the corpus
  lacks stay unchecked.
- Effects outside the container's view, such as the network, are out of reach, as they are out of
  scope under X1 of ADR 20.

## References

- `crates/hellnah-engine/src/replay/`: the host test, the cases, the observer and the comparator.
- [ADR 20](0020-hellnah-decides-the-command-as-written.md): the guarantees the replay checks.
- #50 and #55: the replay and its run over the corpus.
