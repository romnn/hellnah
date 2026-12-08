---
title: Troubleshooting
description: hellnah explain, a policy that does not load, a test that fails, and a call that is not decided the way you expect.
weight: 7
---

# Troubleshooting

Start with `hellnah explain`, which prints what the policy answers for a command and why: each
program the command runs, with its facts and the files it touches, and how far it reached each
rule.

{{< command "hellnah explain 'gh api repos/o/r/pulls | head -3'" >}}

With the [example policy](https://github.com/romnn/hellnah/blob/main/policy/default.toml):

```text
harness
  no rule allows `head -3`

bash and zsh:
  gh api repos/o/r/pulls
    runs /usr/bin/gh
    facts: read_only yes
    default.toml: rule at line 191 (gh api): then yes, else no
    default.toml: rule at line 209 (*): then no
  head -3
    runs /usr/bin/head
    facts: read_only yes
    default.toml: rule at line 209 (*): then no
```

`--cwd` and `--workspace` set where the command runs, and `--harness` which shells read it.

## Every call is denied with "the policy does not load"

`hellnah` denies every call while the policy has an error, and says which:

```text
hellnah: the policy does not load: ~/.config/hellnah/git.toml: rule at line 1 (git push): `when`, line 1 column 1: `git.unpinned_lease` is retired; write `git.force && !git.pinned_lease` in a rule on `command = "git push"`, which also holds for a push that forces without a lease
```

Fix the file it names, then check it with `hellnah test`, which reports the same error. The usual
causes are a fact the program does not define, often one a new version renamed or retired (the
[changelog](https://github.com/romnn/hellnah/blob/main/CHANGELOG.md) says which), a location defined
in two files, and invalid TOML.

When it says it cannot read `…/.config/hellnah` because a run's temporary `HOME` holds no policy,
name the policy with [`HELLNAH_POLICY`]({{< ref "policy.md#where-hellnah-looks" >}}), or on Windows
with `--policy`.

## A test fails

`hellnah test` names each failure. For a corpus case, decide which is right:

- **The policy is right and the case is wrong:** change `expect`.
- **The case is right:** find the rule from the reasons in the message, and change it. Add the call
  to the rule's `examples` too, so the rule keeps proving it.

## "Could not rule out"

```text
k8s.toml: rule at line 12 (kubectl): "kubectl apply -f deploy.yaml": expected harness, got ask (could not rule out: …)
```

`hellnah` cannot tell whether the rule applies to the call, often because part of it is something
`hellnah` does not read, such as a config file the program loads. A deny or ask rule on a command
it names then asks, and no rule can allow the call. If that is what you want, change the example's
`expect`; if the call should be allowed, it needs to be written in a form `hellnah` can read.

## A call is left to the harness when you expected a decision

`hellnah explain`, the log, and a one-case corpus file all give the call's reasons:

- `` no rule allows `…` ``: no allow covers that program. Add one, or leave it to the harness.
- `` `…` may run a file outside `programs` ``: the program is not one of the files in `programs`,
  or something such as `FOO=1` before it can change which file runs. Add the program's directory
  to `programs`, and remember that a symlink counts by the file it leads to.
- `could not rule out: …`: that rule's fact or option is unknown for this call.
  [Commands `hellnah` reads]({{< ref "commands.md" >}}) says when each fact is unknown.
- `part of the command cannot be analyzed: …`: part of the command is opaque, such as a variable as
  a command name or code made while it runs. `hellnah` leaves such calls to the harness on purpose.
