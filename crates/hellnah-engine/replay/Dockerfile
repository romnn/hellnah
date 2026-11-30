# The image the effect replay runs each case in: bash, zsh, strace, and a stand-in for git.
# The replay test mounts its own binary read-only and runs it without network, as an
# unprivileged user, on a read-only root, so a replayed command can reach nothing outside.

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends strace zsh \
 && rm -rf /var/lib/apt/lists/* \
 && touch /etc/hellnah-replay
# A push would reach a remote, so the stand-in only accepts it: the trace records its argv.
COPY --chmod=755 <<'SCRIPT' /usr/bin/git
#!/bin/sh
case "$1" in
    push) exit 0 ;;
    *) echo "stand-in git: unexpected arguments: $*" >&2; exit 97 ;;
esac
SCRIPT
