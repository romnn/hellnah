# Local safety classifiers

Options for judging commands that no rule covers, in harnesses without a frontier safety model of
their own: pi, and OpenCode beyond its rules. All of them are young and none has much usage
evidence. Claude Code's auto mode and Codex's reviewer use frontier models, which are in a
different league.

## Small purpose-built classifiers

- **Tamarillo coding-agent-command-guard-small**
  (<https://huggingface.co/Tamarillo/coding-agent-command-guard-small>):
  - 141M parameters, with ALLOW, ASK and DENY classes;
  - about 13 ms on CPU as INT8 ONNX;
  - about 150 MB, so it needs a warm external host rather than a per-call load.
- **sercand da-command-classifier** (<https://huggingface.co/sercand/da-command-classifier-fp16>):
  - DistilBERT, with safe, needs-approval and dangerous classes;
  - its author warns that it approves some dangerous commands, so it must sit behind rules.
- **TF-IDF plus a linear model**, from one project:
  - about 1 ms on CPU;
  - a reported 92.6% recall at a 0.86% false-positive rate;
  - small enough to embed in the binary, so it is a candidate for a built-in default.

## Judge models wired into harnesses

- **pi-jev-approver** (<https://github.com/phin-tech/pi-jev-approver>) is a pi extension using
  TypeSafe's "Jev" judgment model.
- **construct-auto-classifier** (<https://github.com/godspede/construct-auto-classifier>) covers
  OpenCode and Antigravity. It runs structural rules first, then Jev or a chat model, and claims zero
  dangerous commands allowed in its tests.
- **safe-yolo/agent-guard** (<https://github.com/safe-yolo/agent-guard>) is an OpenCode plugin plus
  a Claude Code hook on a local decision model.
- **opencode-safe-yolo** (<https://github.com/ishpagin/opencode-safe-yolo>) sends each command to an
  OpenAI-compatible endpoint. A safe verdict runs, an unsafe one asks.
- **A local LLM gatekeeper write-up**
  (<https://dev.to/casonadams/curing-agent-approval-fatigue-using-a-local-llm-gatekeeper-for-safe-shell-execution-4hc>)
  suggests `qwen2.5-coder:7b` through Ollama.

## The pattern they share

1. Deterministic rules come first, and no model overrides them.
2. A small classifier judges only the uncertain remainder.
3. When the classifier is unsure, a human decides.
4. Every decision is logged for audit or retraining.

For hellnah, the classifier may only escalate a command, to `ask_user` or `always_deny`, and never
allow one.
