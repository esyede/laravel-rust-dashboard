# Development

| What | Where |
| --- | --- |
| Application setup | `src/app.rs`: migrations, auth, views, routing, middleware |
| Routes | `src/routes/{web,admin,api}.rs` |
| Handlers | `src/http/handlers/` (member), `…/admin/`, `…/api/`: one module per resource |
| Business rules | `src/services/` |
| Models and factories | `src/models/` |
| Pages and components | `resources/views/` (MiniJinja; macros in `components/`) |
| Strings | `lang/{en,id}/*.json`; both locales keep identical keys |
| Mail | `resources/views/mail/templates/{key}.{locale}.tmpl`, sent only through `services::mail::send` |
| Assets | `public/ui/` (AdminLTE, htmx and Alpine vendored, plus `app.js` and `app.css`); no build step |
| Feature switches | `FEATURES` in `src/services/settings.rs`; guard routes with the `feature` middleware |
| Applications | `APPS` in `src/services/applications.rs`; see [Applications](plan-modules.md#applications) |
| Commands and schedule | `src/console/` |

Template and asset changes show on the next page load in local
(`APP_ENV=local`, `APP_DEBUG=true`); translations are read once per process,
and Rust changes restart `laravel dev`. Under `laravel dev` the server runs
with `DEV_LIVE_RELOAD=true`, so open pages reload by themselves once it is
back (an event stream on `/dev/reload`, only with `APP_ENV=local`).
Asset URLs carry a content hash (`asset('/ui/app.css')` renders
`/ui/app.css?v=…`), so browsers keep them for a year and still see every
change.

Conventions: handlers validate, flash and redirect (htmx gets `HX-Location`);
invalid htmx forms answer `422` with the form; every state-changing request
carries the CSRF token; every team query filters by the team in the URL.
Resource handlers keep to `index`, `show`, `create`, `store`, `edit`,
`update` and `destroy`; another action gets its own sub-resource module
(`invitation_resends.rs`, `user_suspensions.rs`).

## Adding a team-scoped module

A migration with `team_id` (cascading delete), a model, a service that
filters by `team_id` and checks the member's `Permissions`
(`src/services/team.rs`), a handler module, routes, a page and a nav item,
strings in `lang/en` and `lang/id`, and a feature test (CRUD, another team's
records answer 404, the permission gate). If it can be switched off or sold
per plan, see [Features, Applications, Settings and Plan Entitlements](plan-modules.md).

## Billing

Switch the `billing` feature on in Admin › Settings › Features after
configuring a payment gateway in its Settings modal: TriPay ships built in
(mode, merchant code, API key, private key; keys stored encrypted, with
"Test connection"). Register `APP_URL/api/webhooks/tripay` as the callback
URL in TriPay's dashboard. Plans (prices and what each includes) are managed
in Admin › Billing › Plans, and payment channels in Admin › Billing › Payment
channels (import from the gateway, then edit or switch off).

Gateways live in `src/services/payment_gateways.rs`: the `Gateway` enum
lists them, and billing talks to them only through its methods (list
channels, create a payment, parse a signed callback, test). A new gateway is
a new variant with those methods and its settings fields.

## 2FA and passkeys

2FA is on by default, so every account can set it up; requiring it of
admins is off by default (turn it on for production). Both switches, and
passkeys, are in Admin › Settings › System › Security.
Once an account has 2FA, it can add passkeys (Touch ID, Windows
Hello, a phone or a security key) on its 2FA page with a current app code;
the login challenge then offers a passkey before the code. Recovery codes
stay the fallback, and turning 2FA off removes the passkeys. Browsers only
allow passkeys over HTTPS (or `localhost`), and a passkey only works on the
`APP_URL` domain it was created for.

## Rotating APP_KEY

Secret settings, 2FA secrets and KYC photos are encrypted with `APP_KEY`;
everything else is hashed and unaffected. Put the new key in `APP_KEY`, then:

```bash
OLD_APP_KEY='<old key>' laravel app:rotate-key --dry-run   # counts only
OLD_APP_KEY='<old key>' laravel app:rotate-key             # re-encrypts
```

It runs beside the live app, so no downtime is needed. Restart the app and
run it once more: it skips what is already rotated and picks up anything
written with the old key before the restart. It works in batches (`--batch`,
`--pause` in milliseconds), one KYC file at a time, and stops before writing
anything when `OLD_APP_KEY` is wrong. Backup archives stay sealed with the
key they were made with: keep the old key in `APP_PREVIOUS_KEYS` until no
backup made before the change is needed (see [Backups](backups.md#app_key)).
If the database leaked together with the old key, also replace the TriPay
keys and the SMTP password at their providers.

## Commands

| Command | Purpose |
| --- | --- |
| `migrate`, `migrate:fresh --seed` | schema, and the demo data |
| `db:seed` | demo data |
| `admin:create {email} {name}` | create an admin (admins never sign up) |
| `mail:preview {email}` | send a sample mail through the template pipeline |
| `app:prune` | delete expired tokens, old notifications, activity and failed jobs (daily, `PRUNE_SCHEDULE`) |
| `billing:run` | issue renewal invoices, send reminders, expire overdue invoices (every 5 minutes) |
| `news:notify` | notify members of news whose publication time has come (every minute) |
| `reminders:send` | send the Reminders app's reminders that are due (every minute) |
| `tasks:notify-due` | tell assignees when a task falls due or is overdue (every 5 minutes) |
| `app:backup`, `app:restore` | see [Backups](backups.md) |
| `app:rotate-key` | see above |
| `queue:work`, `schedule:work` | the worker and the scheduler (`laravel dev` starts both) |

Run them as `laravel <command>` (or `cargo run -- <command>`) in
development, and `./laravel-rust-dashboard <command>` in production.

---

[← Back to README](../README.md)
