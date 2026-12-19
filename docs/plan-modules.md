# Features, Settings and Plan Entitlements

## Feature switches

Every optional module is a `Feature` in `FEATURES`
(`src/services/settings.rs`): its key, the settings row of its switch, the
group it shows in on Admin › Settings › Features, whether it starts on or off
(`.off()`), and its own settings:

```rust
feature(
    "invitations",
    "features.invitations",
    "team",
    &[
        int("limits.team_invites", "invitations", "5", 1, 1000),
        int("invitations.expiry_days", "invitations", "7", 1, 90),
    ],
),
```

A feature with settings gets a **Settings** button beside its switch that
opens a modal built from that list; there is no template per feature. The
switch saves on its own, and settings stay editable while the feature is off,
so it can be configured before it is switched on.

Close a feature's routes with the `feature` middleware
(`src/http/middleware/features.rs`): pages and API routes answer 404 while
it is off.

```rust
route.middleware(feature("invitations")).group(|route| { /* … */ });
```

In code, ask `Settings::load().await?.feature("news")`.

## Settings

Fields are `field(key, card, kind, default)` or `int(key, card, default,
min, max)`; kinds are text, email, int (with bounds), bool, select and
secret. Values live in the `settings` table, cached for
`SETTINGS_CACHE_TTL` seconds; saving clears the cache.

- **Read order:** the value saved in the panel, then the environment
  variable named with `.env("…")` (a fallback, shown as "From env"; saving
  the field moves it to the database), then the default. Only settings a
  deployment shares across installations have one (the S3 bucket and the
  Google OAuth client); the rest live in the database alone.
- **Secret** fields are encrypted with `APP_KEY`, write-only in the panel
  (shown as `••••1a2b`), and every change is in the activity log without
  the value. Changing `APP_KEY` without `app:rotate-key` makes them
  unreadable (see [Development](development.md#rotating-app_key)).
- Only infrastructure stays in the environment: `APP_KEY`, `APP_URL`, the
  database, queue, cache and session.

Settings with no feature switch are cards on Admin › Settings › System
(`SYSTEM`, `MAIL`, `RETENTION`): the app name and locale, sign-up,
maintenance, 2FA and passkeys, login limits, SMTP (with "Send test email";
the mailer reads it on every send, so no restart is needed) and retention.

## Entitlements

The rest of the app never asks which plan a team is on. It asks two
questions, in `src/services/entitlements.rs`:

```rust
use crate::services::entitlements::{self, LIMIT_TEAM_INVITES};

if !entitlements::team_allows(&team, "invitations").await? {
    laravel::abort!(403);
}
let seats = entitlements::team_limit(&team, LIMIT_TEAM_INVITES).await?;
```

- `team_allows(team, key)` is `false` when the feature `key` is switched off
  globally (the admin's switch always wins); otherwise the team's plan
  answers when it says anything about `key`, and the answer is `true` when it
  does not.
- `team_limit(team, key)` is the plan's limit for `key` when it sets one,
  else the admin default, the `limits.<key>` setting.

Plans only answer while the `billing` feature is on; with billing off every
team gets the admin defaults. The plan is read once per request
(`laravel::once_for`), however many checks the request makes.

### What a plan can set

A plan's `entitlements` column holds JSON (`plans::Entitlements`):

```json
{ "limits": { "team_invites": 20 }, "allows": { "api": true, "invitations": true } }
```

Admin › Billing › Plans edits it: a number per limit in `plans::LIMIT_KEYS`
(empty = the admin default) and yes / no / default per capability in
`entitlements::TEAM_CAPABILITIES`.

### Adding a limit or a capability

1. A capability: add its key to `TEAM_CAPABILITIES`; when it is also a
   feature, use the feature's key so the global switch applies. A limit: add
   a `LIMIT_…` constant, put it in `plans::LIMIT_KEYS`, and give it an admin
   default as a `limits.<key>` setting (usually in its feature's settings).
2. Labels for the plan form: `billing.allows.<key>` or
   `billing.admin.limit_<key>` in `lang/en/billing.json` and
   `lang/id/billing.json`.
3. Check it where the rule applies, in the service, not only in the page:
   `team_allows(&team, "<key>")` or `team_limit(&team, LIMIT_…)`.
4. A feature test: the plan grants it, the plan withholds it, the admin
   switch off overrides the plan.

---

[← Back to README](../README.md)
