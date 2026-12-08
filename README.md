# SaaS Starter (Laravel for Rust + MiniJinja + htmx + AdminLTE)

A multi-tenant SaaS starter kit in Rust: a port of
[goravel-starter-kit](https://github.com/esyede/goravel-starter-kit) on
[Laravel for Rust](https://laravel.com/rust/docs), with the same features and
behaviour. Server-rendered UI (MiniJinja templates on AdminLTE, htmx + Alpine),
no JavaScript build step.

**Features**

- **Auth**: passwordless magic links (members and admins), optional 2FA (TOTP
  and recovery codes) with optional passkeys; login guards (rate limits, daily
  mail cap, honeypot, timing and MX checks, suppression list, Turnstile)
- **Teams**: one team per user, roles (`admin` / `editor` / `viewer`), email and
  link invitations with a seat cap
- **Content**: dashboard banner carousel and news (drafts, scheduling, reads)
- **Account**: profile, EN/ID, email change, notifications, devices (sign out,
  new-device alerts), KYC (ID photo and selfie, encrypted), data export,
  account deletion
- **Billing** (optional, off by default): plans with TriPay invoices, trials,
  renewals, grace period
- **Admin panel**: users, teams, KYC review, banners and news, plans and
  invoices, impersonation, activity log, server logs, backups, system
  settings and feature switches
- **API**: read-only REST `/api/v1` with team-scoped Bearer tokens

## Requirements

Rust (stable) and the [`laravel` CLI](https://laravel.com/rust/docs/installation),
or `cargo run -- <command>` in its place. Development runs on SQLite; production
on PostgreSQL, MySQL/MariaDB or SQLite. Node.js only runs the local dev runner
(`laravel dev`); nothing is bundled.

## Get started

```bash
cp .env.example .env
laravel key:generate
laravel migrate --seed     # schema and the 90-day demo data
npm install                # once: the dev runner (concurrently + nodemon)
```

## Run

Locally, `laravel dev` starts the server, a queue worker and the scheduler
together, and restarts them when the code changes (`npm install` once
first: it only fetches the dev runner, there is no frontend build).

In production, keep three things running, and restart the first two on
every deploy:

- the server: `./saas-starter serve`
- a queue worker: `./saas-starter queue:work` (mail is queued and retried;
  `QUEUE_CONNECTION=database` keeps jobs in the `jobs` table)
- the scheduler, from cron every minute:
  `* * * * * cd /path/to/app && ./saas-starter schedule:run >> /dev/null 2>&1`
  (news notices, billing renewals, pruning and backups)

Unlike the Go version, these are separate processes: the server does not
start a worker or the scheduler itself.

## Demo data

`laravel migrate:fresh --seed` rebuilds it (this wipes the database). Sign in
as `demo@saas.test` (team **Acme Inc**); the admin panel is at `/admin` with
`admin@saas.test`. With `MAIL_MAILER=dev` every mail is an HTML file in
`storage/mail/`: open the newest and click the link. Every demo account signs
in at `<name>@saas.test`; locally (`APP_ENV=local`) the MX check lets these
reserved test domains through.

The data covers 90 days: about 40 members in 11 teams with every role,
invitations in every state, KYC in every status, devices, API tokens, 2FA
(`hana@saas.test`; secret in `database/seeders/security.rs`), news, banners,
notifications, the activity trail and every billing state (billing stays off
until switched on in Admin, Settings, Features).

## Test

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## Operate

```bash
laravel migrate --force                                # every release
laravel admin:create admin@example.com "Your Name"     # first deploy only
laravel app:backup --force                             # a backup now
laravel app:restore backup-20261202-023000.zip --force # stop the servers first
laravel app:rotate-key                                 # after changing APP_KEY
```

- `APP_KEY` encrypts 2FA secrets, KYC files and stored secrets, and is not in
  backups: keep it apart, and restore with the same key.
- Behind a load balancer, list it in `HTTP_TRUSTED_PROXIES`. More than one
  instance needs a shared cache (`CACHE_STORE=redis` or `database`).
- Probes: `GET /up` (liveness) and `GET /ready` (the database answers).
- SMTP, gateways, limits and features are set in Admin, Settings, not in env.

## License

MIT, see [`LICENSE.md`](./LICENSE.md).
