# Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI (`.github/workflows/ci.yml`) runs the same three steps on every push to `main` and every pull request, with the tests on SQLite (in memory), PostgreSQL, MySQL and MariaDB. It also fails on any known vulnerability in `Cargo.lock` (`cargo audit`), and runs that audit alone every Monday, so a new advisory is caught even while the code does not change. Dependencies are updated by hand: `cargo update` for compatible releases, and a major version as its own change.

## Choosing the database

`cargo test` uses `DATABASE_URL` from `.env`. Each test borrows a copy of that database and rolls its changes back when it ends. To run against another database:

```bash
DATABASE_URL='sqlite::memory:' cargo test
DATABASE_URL=postgres://postgres@127.0.0.1:5432/laravel_test cargo test
```

With a SQLite file (the default `.env`), a test now and then fails at boot with "the SQLite database is locked by another connection's write". The copy a finished test gives back can reach the next test while the old connection is still closing. Nothing is wrong with the code under test: run it again, or use `sqlite::memory:`, which has no copies to hand over.

---

[← Back to README](../README.md)
