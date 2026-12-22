# Getting Started

## Requirements

Rust (stable) and the [`laravel` CLI](https://laravel.com/rust/docs/installation),
or `cargo run -- <command>` in its place. Development runs on SQLite; production
on PostgreSQL, MySQL/MariaDB or SQLite. Node.js only runs the local dev runner
(`laravel dev`); nothing is bundled.

## Install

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

- the server: `./laravel-rust-dashboard serve`
- a queue worker: `./laravel-rust-dashboard queue:work` (mail is queued and retried;
  `QUEUE_CONNECTION=database` keeps jobs in the `jobs` table)
- the scheduler, from cron every minute:
  `* * * * * cd /path/to/app && ./laravel-rust-dashboard schedule:run >> /dev/null 2>&1`
  (news notices, billing renewals, pruning and backups)

These are separate processes: the server does not start the worker or the
scheduler itself.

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

---

[← Back to README](../README.md)
