# Operations

```bash
laravel migrate --force                                # every release
laravel admin:create admin@example.com "Your Name"     # first deploy only
laravel app:backup --force                             # a backup now
laravel app:restore backup-20261202-023000.zip --force # stop the servers first
laravel app:rotate-key                                 # after changing APP_KEY
```

- `APP_KEY` encrypts 2FA secrets, KYC files and stored secrets, and is not in
  backups: keep it apart, and restore with the same key.
- Behind a load balancer, list its addresses or networks in
  `HTTP_TRUSTED_PROXIES` and name its header in `HTTP_PROXY_HEADER`
  (`X-Forwarded-For`, or a single-value one such as `X-Real-IP` or
  `CF-Connecting-IP`), read only on connections from those proxies. Without
  both, the socket address is the client (and a warning is logged once when
  requests carry `X-Forwarded-For`). `*` is not accepted. More than one
  instance needs a shared cache (`CACHE_STORE=redis` or `database`).
- Probes: `GET /up` (liveness) and `GET /ready` (the database answers).
- `serve` checks its configuration first. It refuses to start, with exit
  code 1 and the reason on stderr, without a valid `APP_KEY`, and in
  production while `APP_DEBUG` is on, `APP_URL` is missing or points at
  localhost, or `MAIL_MAILER` is `dev`. Plain http, a per-process cache or
  file sessions, and SQLite are logged as warnings.
- SMTP, gateways, limits and features are set in Admin, Settings, not in env.
- Logs: `LOG_CHANNEL` picks the channels (`stderr`, `stdout`, `daily` in
  `storage/logs`); `LOG_FORMAT=json` for a log collector. One line per
  request (method, path, status, duration, request id) shows in local;
  elsewhere add it with `LOG_LEVEL=info,laravel::request=debug`.
- Stopping: on SIGTERM the server stops taking new connections at once,
  answers `/ready` with 503 on connections still open, and lets running
  requests finish for up to `SERVER_SHUTDOWN_TIMEOUT` (20 s). Take the
  instance out of the load balancer first (a deregistration delay, or a
  Kubernetes `preStop` sleep), and give the process manager a longer kill
  timeout.
- Framework limits (drain delay, slow-client timeouts) and their stand-ins:
  [Deployment](deployment.md#framework-limits).
- Building, shipping (`public/`, `lang/` and `resources/views` beside the
  binary), the container image and older environment names:
  [Deployment](deployment.md). Backups: [Backups and Restore](backups.md).

## Platform operators and audit

Run migrations from the new release before starting its web processes. Review existing operator access after migration.
Existing accounts and `admin:create` without a role start with platform access.
Use the deployment console to assign the smallest role needed.

| Role | Panel access |
| --- | --- |
| platform | Full platform administration, including impersonation, configuration and MCP |
| kyc | Review KYC submissions and open their documents |
| billing | View invoices and perform invoice operations |
| backup | List, run and download backups |

To create or reassign an operator:

```sh
laravel admin:create reviewer@example.com "KYC Reviewer" --role=kyc
laravel admin:role operator@example.com backup
```

Role changes are checked on subsequent requests and revoke the operator's MCP tokens.
Keep at least one platform operator for provisioning and recovery. Enable the relevant panel
feature for each scoped role before handing over the account.

`ADMIN_REQUIRE_MFA` is on when `APP_ENV=production` and off elsewhere unless set, so local
development signs in with the magic link alone. Before deploying to production, have existing
platform operators enroll in TOTP, store recovery codes securely and verify a fresh sign-in;
an operator who has not enrolled is sent to setup on their next panel request. Setting
`ADMIN_REQUIRE_MFA=false` in production turns it off and logs a preflight warning. This deployment setting
requires operator enrollment independently of the general 2FA switch and prevents removal of
operator TOTP while enabled. Existing enrolled operators still complete the normal login
challenge. Verify that an unenrolled operator is redirected to setup and that a protected panel
page becomes reachable after enrollment. Coordinate new operator enrollment with the account owner
using a verified mailbox. Review or revoke pre-existing MCP credentials during rollout because the
MCP endpoint authenticates bearer tokens issued through the panel.

For off-host audit retention, set `AUDIT_LOG_EXPORT=true`. Use `LOG_CHANNEL=stderr` and
`LOG_FORMAT=json` at `LOG_LEVEL=info` or more verbose. Collect JSON lines whose message is
`audit.event` and decode the `fields.audit_event` JSON string.
Forward only the resulting event objects. Include service and deployment identifiers at the
collector so IDs scoped to different databases remain distinguishable. The export includes
action, time, actor, team and subject identifiers when available, and the local activity ID when
the database insert succeeded. Operator provisioning, role changes, and completed restores made through the CLI also
emit events. Correlate these console events with your shell or deployment audit logs for operator identity. The export excludes free-form activity properties and request headers.

Run the collector with a persistent buffer and its own credentials. Route events over TLS to a
destination with append-only ingestion and retention managed separately from the app. Give the
app and collector writer no permission to rewrite or delete stored events. Configure alerts for
collector failures or missing ingestion. To validate, change a disposable operator's role and
check that the destination records its ID and new role. Then test a panel action and trace its
actor and subject IDs. Local activity pruning still follows the activity-log retention in Settings › System › Retention. Set the
destination's retention for your investigation and privacy requirements. Log forwarding depends on
the deployed collector and storage policy.

## MCP SQL access

An MCP token created with **Allow read-only SQL** also gets `describe_tables` and `sql_query`. Other tokens
keep the fixed lookups only. A query must be one SELECT (CTEs, joins and aggregates are fine) that calls
only common functions. It may not contain comments or variables, and it may not name a secret column
(token hashes, 2FA secrets, payloads, payment codes) or the `sessions` and `cache` tables. It runs in a
transaction that is always rolled back. On Postgres that transaction is read-only, so the database itself
refuses writes. On MySQL, MariaDB and SQLite, the query check and the rollback keep it to reads. Queries
stop after 5 seconds and return at most 500 rows.

In the results, secret values read `[hidden]`. Names, email addresses, phone numbers and IP addresses
come back masked, including inside JSON columns. Masking keys on column names, so `plans.name` is masked
too; query `code` instead. A name, phone, email or IP column may appear in the SELECT list as
itself, or under an alias of that kind (`lower(name) AS name`), so that it stays masked. Every query is
written to the audit log with the token that sent it.

---

[← Back to README](../README.md)
