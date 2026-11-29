# syntax=docker/dockerfile:1
# The image a containerized QA cycle runs each target in
# (`agent-mux project qa-trail run <milestone> --container`).
# Written by `agent-mux project qa-trail image`; the build context is a
# checkout of agent-mux, since the image needs a Linux build of it.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked --bin agent-mux \
 && cp target/release/agent-mux /agent-mux

FROM node:22-bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends bash ca-certificates curl git \
 && curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg \
      -o /usr/share/keyrings/githubcli-archive-keyring.gpg \
 && echo "deb [arch=$(dpkg --print-architecture) signed-by=/usr/share/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" \
      > /etc/apt/sources.list.d/github-cli.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends gh \
 && rm -rf /var/lib/apt/lists/*
{{HARNESS}}
COPY --from=build /agent-mux /usr/local/bin/agent-mux
RUN agent-mux --version
