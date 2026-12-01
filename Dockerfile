# The lockstep server (vs-server). Build from the repo root:
#   docker build -t vox-server .
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p vs-server

FROM debian:bookworm-slim
RUN useradd --system --no-create-home vox
COPY --from=build /src/target/release/vs-server /usr/local/bin/vs-server
USER vox
EXPOSE 9000
# The reverse proxy serves the client; this only relays lobbies and turns.
ENTRYPOINT ["vs-server", "--port", "9000"]
