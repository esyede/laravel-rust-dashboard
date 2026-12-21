<h1 align="center">Laravel Rust Dashboard</h1>
<p align="center">
  <img src="https://github.com/esyede/laravel-rust-dashboard/actions/workflows/ci.yml/badge.svg" alt="build"/>
  <img src="https://img.shields.io/github/languages/top/esyede/laravel-rust-dashboard" alt="language"/>
  <img src="https://img.shields.io/github/license/esyede/laravel-rust-dashboard" alt="license"/>
  <img src="https://img.shields.io/github/languages/code-size/esyede/laravel-rust-dashboard" alt="size"/>
  <img src="https://img.shields.io/badge/PRs-welcome-brightgreen.svg" alt="pulls"/>
</p>

## What is Laravel Rust Dashboard?

Laravel Rust Dashboard is a multi-tenant SaaS starter kit in Rust, built on [Laravel for Rust](https://laravel.com/rust/docs).
Its UI is server-rendered with MiniJinja templates on AdminLTE, made interactive with htmx and Alpine.js,
with no JavaScript build step. Start your next SaaS with teams, billing, an admin panel and an API already in place.

## Features

- **Authentication**: Passwordless magic links for members and admins, with separate member login and register forms, optional 2FA (TOTP and recovery codes) and passkeys.
- **Login Protection**: Rate limits, a daily mail cap, bot traps, MX check, mail suppression list and Cloudflare Turnstile.
- **Teams**: members switch between the teams they own or joined (how many they may start is an admin setting), roles (`admin` / `editor` / `viewer`), email and link invitations with a seat cap.
- **Content**: Dashboard banner carousel and news with drafts, scheduling and reader counts.
- **Account**: Profile, English and Indonesian, email change, notifications, devices, KYC, data export and account deletion.
- **Billing**: Optional paid plans with TriPay invoices, trials, renewals and grace periods.
- **Admin Panel**: Users, teams, KYC review, content, plans and invoices, impersonation, activity and server logs, settings and feature switches.
- **Operations**: Backups, restore, key rotation, health and readiness probes.
- **REST API**: Read-only `/api/v1` with team-scoped Bearer tokens.

## System Requirements

- **Rust**: The stable toolchain
- **Laravel CLI**: The [`laravel` command](https://laravel.com/rust/docs/installation), or `cargo run -- <command>` in its place
- **Database**: SQLite for development; PostgreSQL, MySQL/MariaDB or SQLite in production
- **Node.js**: Only for the local dev runner (`laravel dev`); nothing is bundled

## Quick Start

```bash
cp .env.example .env
laravel key:generate
laravel migrate --seed      # schema and 90 days of demo data
npm install && laravel dev  # server, queue worker and scheduler
```

Sign in as `demo@saas.test`, or open `/admin` as `admin@saas.test`. The login link arrives as an HTML file in `storage/mail/`.

## Documentation

Every topic lives in the [`docs`](./docs) folder. The framework itself is documented at [laravel.com/rust/docs](https://laravel.com/rust/docs).

| Group | Topics |
| --- | --- |
| **Getting Started** | [Installation, Running & Demo Data](docs/getting-started.md) · [Development](docs/development.md) · [Testing](docs/testing.md) |
| **Operations** | [Deployment](docs/deployment.md) · [Maintenance](docs/operations.md) · [Backups & Restore](docs/backups.md) |
| **Reference** | [Features, Applications, Settings & Plan Entitlements](docs/plan-modules.md) · [REST API](docs/api.md) |

## Get Involved

Help shape Laravel Rust Dashboard! Submit pull requests to the [official repository](https://github.com/esyede/laravel-rust-dashboard)
or open an [issue](https://github.com/esyede/laravel-rust-dashboard/issues) to report a bug or suggest an idea.

## License

Laravel Rust Dashboard is released under the [MIT License](LICENSE.md). This means,
you can modify, redistribute, and use it for personal or commercial purposes, as long as the original attribution is included.
No warranties or liabilities are provided for any damages.
