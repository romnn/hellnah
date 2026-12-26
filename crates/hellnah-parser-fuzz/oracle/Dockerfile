# The reference shells for the parser fuzzer: bash 5.2, dash, zsh 5.9 and bash-oracle.
# The fuzzer runs oracle.sh in a container from this image with `--network none`, so no input
# is ever evaluated on the host.

# From Docker Hub, which does not limit what GitHub's runners pull, as its mirror at AWS does.
# CI builds from the copy that .github/actions/base-image keeps, which names this image too.
FROM debian:trixie-slim AS bash-oracle
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates gcc libc6-dev git make \
 && rm -rf /var/lib/apt/lists/*
# bash-oracle is a bash 5.3 fork that prints its AST as s-expressions instead
# of running the input (https://github.com/ldayton/bash-oracle, GPL-3.0).
RUN git clone https://github.com/ldayton/bash-oracle /src \
 && cd /src && git checkout 5a0564a \
 && touch configure && ./configure && make -j"$(nproc)" CFLAGS="-DBASH_ORACLE -O2" \
 && strip bash-oracle

FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends zsh \
 && rm -rf /var/lib/apt/lists/*
COPY --from=bash-oracle /src/bash-oracle /usr/local/bin/bash-oracle
