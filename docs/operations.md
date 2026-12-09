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

---

[← Back to README](../README.md)
