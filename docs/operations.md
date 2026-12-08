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
- Behind a load balancer, list it in `HTTP_TRUSTED_PROXIES`; the client IP
  then comes from `X-Forwarded-For`, or from the single-value header named
  in `HTTP_PROXY_HEADER` (`X-Real-IP`, `CF-Connecting-IP`), read only on
  connections from those proxies. More than one
  instance needs a shared cache (`CACHE_STORE=redis` or `database`).
- Probes: `GET /up` (liveness) and `GET /ready` (the database answers).
- `serve` checks its configuration first. It refuses to start, with exit
  code 1 and the reason on stderr, without a valid `APP_KEY`, and in
  production while `APP_DEBUG` is on, `APP_URL` is missing or points at
  localhost, or `MAIL_MAILER` is `dev`. Plain http, a per-process cache or
  file sessions, and SQLite are logged as warnings.
- SMTP, gateways, limits and features are set in Admin, Settings, not in env.

---

[← Back to README](../README.md)
