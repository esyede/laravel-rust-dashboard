# syntax=docker/dockerfile:1

# Build: one release binary. Migrations and the schema are compiled in;
# public/, lang/ and resources/views are read from disk at run time and are
# copied next to the binary below.
FROM rust:1-trixie AS build
WORKDIR /src
# Shown on the admin dashboard; the image build has no Git history, so pass
# it in: --build-arg VERSION=$(git describe --tags --always --dirty)
ARG VERSION=
ENV APP_VERSION=${VERSION} \
	CARGO_BUILD_BUILD_DIR=/src/target \
	CARGO_INCREMENTAL=0
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
	--mount=type=cache,target=/src/target \
	cargo build --release --locked \
	&& mkdir -p /out/storage/app /out/storage/logs \
	&& cp target/release/laravel-rust-dashboard /out/laravel-rust-dashboard

# Run: no shell or package manager, glibc, CA certificates and time zones
# only, as an unprivileged user. storage/ (logs, local uploads and backups,
# SQLite, dev mail) is the only writable path: mount a volume there, or use
# S3 and a server database.
FROM gcr.io/distroless/cc-debian13:nonroot
WORKDIR /app
COPY --from=build /out/laravel-rust-dashboard /app/laravel-rust-dashboard
COPY --from=build /src/public /app/public
COPY --from=build /src/lang /app/lang
COPY --from=build /src/resources/views /app/resources/views
COPY --from=build --chown=65532:65532 /out/storage /app/storage
ENV APP_ENV=production \
	APP_DEBUG=false \
	SERVER_HOST=0.0.0.0 \
	SERVER_PORT=8000 \
	LOG_CHANNEL=stdout
EXPOSE 8000
VOLUME ["/app/storage"]
# Configure with environment variables (APP_KEY, APP_URL, DATABASE_URL, …);
# there is no .env in the image. The same image runs the queue worker
# (`queue:work`) and the scheduler (`schedule:run`, or `schedule:work`).
# The server waits up to SERVER_SHUTDOWN_TIMEOUT (20s) for requests in
# flight after SIGTERM: give the container longer than that to stop
# (docker run --stop-timeout 30).
# Probes: GET /up (alive) and /ready (take traffic).
ENTRYPOINT ["/app/laravel-rust-dashboard"]
