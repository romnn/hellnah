# 42. A rule may read a variable the call gets

**Status:** accepted · **Date:** 2026-12-29

## Context

A rule could read the options of a call, but not the variables set for it. Some programs take their
most important setting from one: `docker` picks its daemon from `DOCKER_HOST`, which agents export
once before several calls. A policy that asks before a container is removed could not tell the user's
daemon from a rootless one for throwaway containers. In five days of one decision log, 45 of 61 asks
over a docker rule named the rootless daemon this way (#478). A rule cannot compute the value from
the call's words, so the engine has to know it (ADR 6).

## Decision

- `env(NAME)` is the value a variable has in the environment the program gets, `""` where it gets
  none. It takes one name in quotes, in a `command` rule.
- The walk already works out the environment a program passes on to the programs it starts. `env()`
  reads that one, for builtins too, and has no account of its own.
- The value is unknown where hellnah cannot read it, and where the environment the shell starts with
  has the variable but the harness does not report its value.
- `sudo`, `env -i`, `mise exec`, `uv run` and the like change the environment in ways the walk does
  not follow. It reads what they start as if it inherited the environment, so that rules on paths
  still hold (ADR 35). For `env()` that reading could be wrong, as `sudo docker rm web` reaches the
  system's daemon, so every variable is unknown there. That includes one set inside, since its value
  may come from another, as in `sudo bash -c 'KUBECONFIG=$HOME/.kube/config kubectl get pods'`.

## What this amends

- **ADR 2.** A `command` rule's condition reads the call's variables through `env()`.

## Consequences

- `export DOCKER_HOST=unix:///run/user/1000/docker.sock; docker rm -f web` can be told apart from
  `docker rm -f web`, and an option that overrules the variable is the rule's to name, as with
  `!flag("-H")`.
- A rule on a variable the user's own environment sets asks, unless the harness reports its value.

## References

- #478; ADR 2, ADR 6, ADR 35
