---
title: Troubleshooting
description: A policy that does not load, a test that fails, and a call that is not decided the way you expect.
weight: 7
---

# Troubleshooting

## Every call is denied with "the policy does not load"

`hellnah` denies every call while the policy has an error, and says which:

```text
hellnah: the policy does not load: ~/.config/hellnah/git.toml: rule "git push": the model of "git push" defines no fact "force_with_lease"; it defines ["force", "unpinned_lease", "sets_identity", "dynamic_code"]
```

Fix the file it names, then check it with `hellnah test`, which reports the same error. The usual
causes are a fact the program does not define, often one a new version renamed (the
[changelog](https://github.com/romnn/hellnah/blob/main/CHANGELOG.md) says which), a location defined
in two files, and invalid TOML.

When it says it cannot read `…/.config/hellnah` because a run's temporary `HOME` holds no policy,
name the policy with [`HELLNAH_POLICY`]({{< ref "policy.md#where-hellnah-looks" >}}), or on Windows
with `--policy`.

## A test fails

`hellnah test` names each failure. For a corpus case, decide which is right:

- **The policy is right and the case is wrong:** change `expect`.
- **The case is right:** find the rule from the reasons in the message, and change it. Add the call
  to the rule's `match` or `not_match` too, so the rule keeps proving it.

## "Matched it as unknown"

```text
k8s.toml: rule "kubectl": "kubectl apply -f deploy.yaml": expected this rule not to match it, but it matched it as unknown
```

`hellnah` cannot rule the call out for this rule, often because part of it is something `hellnah` does
not read, such as a config file the program loads. The call is then not decided by that rule, and
cannot be allowed by any rule. If that is what you want, remove the example from `not_match`; if
the call should be allowed, it needs to be written in a form `hellnah` can read.

## A call is left to the harness when you expected a decision

Run it through log-only mode, or a one-case corpus file, and read its `reasons`:

- `could not rule out: rule "…" matched`: that rule's fact or option is unknown for this call.
  [Commands `hellnah` reads]({{< ref "commands.md" >}}) says when each fact is unknown.
- `part of the command cannot be analyzed: …`: part of the command is opaque, such as a variable as
  a command name or code made while it runs. `hellnah` leaves such calls to the harness on purpose.
- An empty list: no rule applies to the call. Add one, or leave it to the harness.

A call an `allow` rule matches is still left to the harness when one of its programs is not in the
`programs` location. Add the program's directory there, and remember that a symlink counts by the
file it leads to.
