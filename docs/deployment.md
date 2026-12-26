# Deployment

## Build a release

```bash
./release.sh                            # dist/laravel-rust-dashboard-<version>.tar.gz for this machine
./release.sh x86_64-unknown-linux-gnu   # another target (its toolchain and linker installed)
```

The version comes from `git describe --tags --always --dirty` (override with
`VERSION=…`). It is compiled in and shown on the admin dashboard; a plain
`cargo build` stamps it the same way, falling back to the package version
without Git.

## What ships

The binary holds the code, the migrations and the schema. It reads these
from disk while it runs, so they ship beside it (the release archive already
holds them):

| Path | Holds |
| --- | --- |
| `public/` | CSS, JS and images under `/ui` (versioned with a content hash) |
| `lang/` | translations (`en`, `id`) |
| `resources/views/` | page, mail and legal templates |
| `storage/` | written at run time: logs, dev mail, local uploads, local backups, SQLite; keep it writable and persistent |

Start the binary from the directory that holds them, or set `APP_BASE_PATH`
to it in the process manager's environment (systemd `WorkingDirectory=` works
too; `APP_BASE_PATH` cannot be set in `.env`, which is read from that very
directory). With `FILESYSTEM_DISK=s3` the uploads go to an S3-compatible
bucket (AWS S3, Cloudflare R2, MinIO; `AWS_*` in `.env.example`); keep it
private. Switching disks does not move existing files: copy the `kyc`,
`banners` and `news-images` folders of `storage/app/private` to the bucket
under the same keys first.

On every release:

```bash
./laravel-rust-dashboard migrate --force
./laravel-rust-dashboard admin:create admin@example.com "Your Name"   # first deploy only
```

Then restart the three processes (see [Getting Started](getting-started.md#run)):
the server, a queue worker (`queue:work`; `QUEUE_CONCURRENCY=N` or
`--concurrency=N` for N jobs at once) and the scheduler (`schedule:run` from cron every minute, or a long
running `schedule:work`).

## Container image

The `Dockerfile` builds the release binary and copies it with `public/`,
`lang/` and `resources/views` into a distroless image (glibc, CA
certificates and time zones; no shell) that runs as an unprivileged user.

```bash
docker build --build-arg VERSION=$(git describe --tags --always --dirty) -t laravel-rust-dashboard .
docker run --rm --env-file prod.env -v app-storage:/app/storage laravel-rust-dashboard migrate --force
docker run -d --name web --env-file prod.env -v app-storage:/app/storage -p 8000:8000 --stop-timeout 30 laravel-rust-dashboard
docker run -d --name worker --env-file prod.env -v app-storage:/app/storage --stop-timeout 30 laravel-rust-dashboard queue:work
docker run -d --name scheduler --env-file prod.env -v app-storage:/app/storage laravel-rust-dashboard schedule:work
```

The image is configured with environment variables only (there is no `.env`
inside); it listens on `0.0.0.0:8000` and logs to stdout. `/app/storage` is
its only writable path: keep it on a volume, or use `FILESYSTEM_DISK=s3` and a
server database. CI builds the image on every push (the "Container image"
job) and starts it once.

## Production environment

```ini
APP_ENV=production
APP_DEBUG=false
APP_URL=https://your-domain.example   # links in mails are built from it; passkeys are bound to its domain
APP_KEY=base64:…                      # keep it stable and backed up: 2FA secrets, KYC files and stored secrets depend on it
DATABASE_URL=postgres://app:secret@db.internal/app
MAIL_MAILER=smtp                      # SMTP itself is set in Admin › Settings › System › Mail
QUEUE_CONNECTION=database
HTTP_TRUSTED_PROXIES=10.0.0.0/8       # behind a load balancer: its addresses or networks
HTTP_PROXY_HEADER=X-Forwarded-For     # and the header it names the client in
```

Generate a key with `./laravel-rust-dashboard key:generate --show`. SMTP, payment
gateways, limits and features are set in the admin panel, not in the
environment.

With `APP_ENV=production` the server refuses to start (exit code 1, the
reason on stderr) while `APP_DEBUG` is on, `APP_URL` is missing or points at
localhost, or `MAIL_MAILER` is `dev`; a missing or malformed `APP_KEY` is
refused in every environment. Plain http, a per-process cache and SQLite are
logged as warnings.

More than one instance needs a shared cache and session store
(`CACHE_STORE=database` and `SESSION_DRIVER=database`, the defaults, or
`redis`), so rate limits, cached settings and sign-ins follow a visitor
across instances. Backups, restores and archive deletions take a lock and
never overlap.

For more throughput set both to `redis` (with `REDIS_URL`): every request
reads its session, cached settings and rate limits there instead of the
database. Switching the session store signs everyone out once.

## Access logs and payment recovery

Configure the load balancer and reverse proxy to redact token-bearing paths, including
member and admin magic links, invitations and device revocation links. Access and error logs
should omit bearer headers, cookies and query strings. Keep `APP_DEBUG=false` on public
instances.

A payment attempt with an uncertain gateway response keeps its merchant reference. A retry and
the billing scheduler look up that reference in TriPay. An empty lookup leaves the attempt
pending. Check the merchant dashboard by that exact reference before resolving the invoice
manually, especially if a transaction might still be payable. Keep the billing scheduler
running so pending lookups and receipt emails can be retried.

## Email and spam

The login form only sends to existing accounts. Registration sends a
confirmation link, or a sign-in link if the address already has an account.
Admin › Settings › Login protection controls the per-address and per-IP
request limits for both forms. Each form uses separate counters and a
separate email budget. The defaults are 1,000 login emails and 250
registration emails per UTC day. Requests that fail the form checks and
login requests for unknown addresses do not spend an email slot.

- Turn on Turnstile (Admin › Settings › Features), configure both
  production keys and restrict the widget to the production hostname.
  Confirm that the server rejects a request without a valid token.
- Share the cache across replicas and configure trusted proxies to pass
  the actual visitor IP. The application keeps its address/IP limits and
  email budgets even when you add edge protection.
- If the public hostname is proxied through Cloudflare, configure separate
  [WAF rate limiting rules](https://developers.cloudflare.com/waf/rate-limiting-rules/)
  for `/login/magic-link` and `/register` when your plan allows it.
  Restrict them to POST if available. Tune the thresholds against normal
  traffic, including users sharing one public IP.
- Adjust the two email budgets for normal traffic. An exhausted budget
  only pauses that form until 00:00 UTC. The admin dashboard and activity
  log show the affected form. The application allows requests if the
  budget counter is unavailable, so set a send-volume or spending alert
  with your email provider and monitor cache errors.
- Send through a transactional mail service from a subdomain of its own
  (for example `mail.your-domain.example`) with SPF, DKIM and DMARC set, so
  abuse of the forms cannot hurt the reputation of the main domain.
- The SMTP server must offer STARTTLS (or TLS on port 465); mail is only
  sent in the clear to a server on the same machine.
- A mail is never sent twice. If the worker dies or the connection drops
  after the content went to the SMTP server but before it confirmed, nobody
  can tell whether the mail was taken: it is not sent again, and the mail
  log shows it as failed with that reason. Send it again by hand if needed.
- Only addresses the SMTP server refuses outright are suppressed. Bounces
  and complaints the service reports later reach the app only through that
  service's webhook: point it at a small handler that calls
  `mail_suppressions::add`, so those addresses get no more mail. Admins
  see and lift them from the "Suppressed addresses" link on the Login
  protection card.

## Stopping and probes

- `GET /up` is liveness: `200` while the process serves.
- `GET /ready` is readiness: `503` while the database does not answer, and
  from the moment a shutdown signal arrives.

On SIGTERM the server stops accepting connections at once, answers `/ready`
with `503` on connections that stay open, and lets requests in flight finish
for up to `SERVER_SHUTDOWN_TIMEOUT` seconds (default `20`). So take the
instance out of the load balancer before the signal: a deregistration delay
on the balancer, or in Kubernetes a `preStop` hook with the built-in sleep
action (no shell needed in the image):

```yaml
lifecycle:
  preStop:
    sleep:
      seconds: 5
```

Give the process manager a kill timeout above the drain plus the shutdown
timeout: `docker run --stop-timeout 30`, systemd `TimeoutStopSec=30`, or
Kubernetes `terminationGracePeriodSeconds: 30`.

Point the load balancer at `/ready` and restarts at `/up`.

## Logs

`LOG_CHANNEL` picks the channels (`stderr`, `stdout`, `daily` in
`storage/logs`, comma separated) and `LOG_FORMAT=json` suits a log collector.
`LOG_LEVEL` is `info` unless set; add one line per request with
`LOG_LEVEL=info,laravel::request=debug`. Every response carries an
`X-Request-Id`, and every log line of a request carries it too.

## Timeouts

- `HTTP_REQUEST_TIMEOUT` (10 s) caps one request's handler; keep it above
  the payment gateway's 8 s.
- `DB_STATEMENT_TIMEOUT` (0, off) caps one SQL statement in the web server:
  PostgreSQL `statement_timeout`, MySQL `max_execution_time` (`SELECT`
  only), MariaDB `max_statement_time` (use a `mariadb://` URL). Commands,
  the worker and the scheduler never get it, so backups read whole tables.
- Slow clients (reading headers and bodies, idle keep-alive connections) are
  best limited by the proxy in front; the server itself caps open
  connections with `SERVER_MAX_CONNECTIONS` (8192).

## Framework limits

The server and the worker come from the Laravel for Rust framework, which
leaves a few knobs out. Each has a stand-in:

| Missing | Why | Instead |
| --- | --- | --- |
| A drain delay after SIGTERM | The server stops accepting connections as soon as the signal arrives; the application cannot delay it | Take the instance out of the balancer first: a Kubernetes `preStop` sleep or a deregistration delay (see [Stopping and probes](#stopping-and-probes)). `/ready` answers `503` on connections still open |
| Read and write timeouts for slow clients | The server has no such settings (it only closes a connection idle for `SERVER_IDLE_TIMEOUT`, 75 seconds by default; keep that above the proxy's upstream idle timeout, or `0` to never close) | The proxy's timeouts (nginx `client_header_timeout`, `client_body_timeout`, `send_timeout`, `keepalive_timeout`; an ALB's idle timeout), plus `SERVER_MAX_CONNECTIONS` |
| A command that frees jobs of a dead worker | Not needed: a reserved job is leased for 60 seconds and renewed while it runs, so another worker takes it about a minute after its worker died | Nothing to run |
| Worker and scheduler inside the server process | Each runs as its own command | Run `queue:work` and `schedule:work` (or cron `schedule:run`) beside the server; `laravel dev` starts all three |
| A worker concurrency setting | `queue:work` reads it only as a flag | `QUEUE_CONCURRENCY` fills the flag when it is not given, so an image without a shell can set it |
| A branded page for an unknown `/api/*` path | API routes answer in JSON | The JSON `404`, which API clients can read |

## Optional variables

Mail, display timezone, retention, Turnstile, TriPay and the backup disk are
saved in Admin › Settings and have no variable. These are read when set and
are not in `.env.example`:

| Variable | Default | Purpose |
| --- | --- | --- |
| `APP_LOCALE` | `en` | Locale of guests and new accounts until Settings › System sets one |
| `TRIPAY_BASE_URL` | by mode | Points TriPay calls at a mock |

## Environment names

Older deployments may use other names for some variables. These are still
read when the current name is unset:

| Current | Also read | Notes |
| --- | --- | --- |
| `DATABASE_URL` | `DB_HOST`, `DB_PORT`, `DB_DATABASE`, `DB_USERNAME`, `DB_PASSWORD`, `DB_SSLMODE` | Built into a URL for the driver named by `DB_CONNECTION` (`postgres`, `mysql`, `mariadb`; with `sqlite`, `DB_DATABASE` is the file) |
| `DB_MAX_CONNECTIONS` | `DB_MAX_OPEN_CONNS` | Pool size per instance |
| `SERVER_HOST`, `SERVER_PORT` | `APP_HOST`, `APP_PORT` | |
| `SESSION_SECURE_COOKIE` | `SESSION_SECURE` | Unset: secure when `APP_URL` is https |
| `MAIL_MAILER` | `MAIL_DRIVER` | `dev` or `smtp` |
| `AWS_SECRET_ACCESS_KEY` | `AWS_ACCESS_KEY_SECRET` | Uploads and backups |
| `AWS_DEFAULT_REGION` | `AWS_REGION` | Uploads and backups |
| `AWS_USE_PATH_STYLE_ENDPOINT` | `AWS_USE_PATH_STYLE` | Uploads and backups |

Some older variables have no counterpart:

| Variable | Instead |
| --- | --- |
| `DB_MAX_IDLE_CONNS` | Idle connections close after 10 minutes |
| `RUN_QUEUE_WORKER`, `RUN_SCHEDULER` | The worker and the scheduler are separate processes: run them where wanted |
| `HTTP_READ_TIMEOUT`, `HTTP_IDLE_TIMEOUT`, `HTTP_WRITE_TIMEOUT` | The proxy's timeouts; `HTTP_REQUEST_TIMEOUT` for handlers |
| `LOG_STDOUT` | `LOG_CHANNEL=stdout` (or `stderr,daily`, …) |
| `LOG_REQUESTS` | `LOG_LEVEL=info,laravel::request=debug` |
| `JWT_SECRET`, `GRPC_HOST`, `GRPC_PORT` | Unused |

---

[← Back to README](../README.md)
