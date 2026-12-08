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
- Behind a load balancer, list it in `HTTP_TRUSTED_PROXIES`. More than one
  instance needs a shared cache (`CACHE_STORE=redis` or `database`).
- Probes: `GET /up` (liveness) and `GET /ready` (the database answers).
- SMTP, gateways, limits and features are set in Admin, Settings, not in env.

---

[← Back to README](../README.md)
