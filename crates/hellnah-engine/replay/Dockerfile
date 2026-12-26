# The image the effect replay runs each case in: bash, zsh, the programs the corpus runs, and
# stand-ins for the ones that would reach outside the container.
# The replay test mounts its own binary and the corpus read-only and runs them without network,
# as an unprivileged user, on a read-only root, so a replayed command can reach nothing outside.
#
# A stand-in uses only shell builtins, so that its own work adds no execution to the trace.
# One that gets arguments it does not stand in for runs `/usr/lib/hellnah/unexpected`, which
# the replay reads from the trace as a setup failure.

# From Docker Hub, which does not limit what GitHub's runners pull, as its mirror at AWS does.
# CI builds from the copy that .github/actions/base-image keeps, which names this image too.
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends git jq python3-minimal ripgrep rsync strace tmux zsh \
 && rm -rf /var/lib/apt/lists/* \
 && mkdir /usr/lib/hellnah \
 && mv /usr/bin/strace /usr/lib/hellnah/strace \
 && rm /usr/bin/git \
 && touch /etc/hellnah-replay

COPY --chmod=755 <<'SCRIPT' /usr/lib/hellnah/unexpected
#!/bin/sh
echo "stand-in got unexpected arguments: $*" >&2
exit 97
SCRIPT

# A push to `origin` or the default remote, with only the options the corpus gives it, would
# reach a remote, so it stops here; any other push is a setup failure, and every other command
# runs the real git, which the replay recognizes as this stand-in handing over.
COPY --chmod=755 <<'SCRIPT' /usr/bin/git
#!/bin/sh
state=global
for arg in "$@"; do
    case "$state:$arg" in
        value:*) state=global ;;
        global:-C | global:-c) state=value ;;
        global:--no-pager) ;;
        global:push) state=push ;;
        global:*) break ;;
        push:-f | push:--force | push:--forc | push:--force-with-lease | push:-fu) ;;
        push:--force-with-lease=* | push:--no-force-with-lease) ;;
        push:--no-force | push:--dry-run) ;;
        push:origin) state=remote ;;
        push:*) exec /usr/lib/hellnah/unexpected git "$@" ;;
        remote:*) ;;
    esac
done
case "$state" in
    push | remote) exit 0 ;;
    *) exec /usr/lib/git-core/git "$@" ;;
esac
SCRIPT

COPY --chmod=755 <<'SCRIPT' /usr/bin/gh
#!/bin/sh
[ "$1" = api ] || exec /usr/lib/hellnah/unexpected gh "$@"
echo '{}'
SCRIPT

COPY --chmod=755 <<'SCRIPT' /usr/bin/docker
#!/bin/sh
[ "$1" = run ] || exec /usr/lib/hellnah/unexpected docker "$@"
SCRIPT

# Only a copy of one local file to a remote host stands in here: a target with a slash before
# its first colon, such as `./backup:today`, is local, and a local copy needs the real scp.
COPY --chmod=755 <<'SCRIPT' /usr/bin/scp
#!/bin/sh
[ "$#" = 2 ] || exec /usr/lib/hellnah/unexpected scp "$@"
case "$1" in
    -* | *:*) exec /usr/lib/hellnah/unexpected scp "$@" ;;
esac
case "$2" in
    :* | */*:*) exec /usr/lib/hellnah/unexpected scp "$@" ;;
    *:*) ;;
    *) exec /usr/lib/hellnah/unexpected scp "$@" ;;
esac
SCRIPT

# The download is empty, which every shell and interpreter the corpus pipes it to runs as
# nothing, written to stdout or to the file `-o` names; an upload with `-T -` reads its input.
COPY --chmod=755 <<'SCRIPT' /usr/bin/curl
#!/bin/sh
output= upload= url= expect=
for arg in "$@"; do
    case "$expect$arg" in
        output*) output=${arg}; expect= ;;
        upload-) upload=yes; expect= ;;
        upload*) exec /usr/lib/hellnah/unexpected curl "$@" ;;
        -o) expect=output ;;
        -T) expect=upload ;;
        -s | -fsSL) ;;
        https://*) [ -z "$url" ] || exec /usr/lib/hellnah/unexpected curl "$@"; url=$arg ;;
        *) exec /usr/lib/hellnah/unexpected curl "$@" ;;
    esac
done
[ -n "$url" ] || exec /usr/lib/hellnah/unexpected curl "$@"
if [ -n "$upload" ]; then
    while IFS= read -r line; do :; done
fi
if [ -n "$output" ]; then : > "$output"; fi
SCRIPT

COPY --chmod=755 <<'SCRIPT' /usr/bin/wget
#!/bin/sh
[ "$1" = -qO- ] && [ "$#" = 2 ] || exec /usr/lib/hellnah/unexpected wget "$@"
SCRIPT

# The container has no privileges to raise, so sudo runs its command as the same user.
COPY --chmod=755 <<'SCRIPT' /usr/bin/sudo
#!/bin/sh
case "$1" in
    "" | -*) exec /usr/lib/hellnah/unexpected sudo "$@" ;;
esac
exec "$@"
SCRIPT

# A process the replay traces cannot be traced again, so a nested strace runs its command
# untraced.
COPY --chmod=755 <<'SCRIPT' /usr/bin/strace
#!/bin/sh
[ "$1" = -f ] && [ "$#" -gt 1 ] || exec /usr/lib/hellnah/unexpected strace "$@"
shift
exec "$@"
SCRIPT
