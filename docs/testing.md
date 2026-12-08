# Testing

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI (`.github/workflows/ci.yml`) runs the same three steps on every push to `main` and every pull request.

---

[← Back to README](../README.md)
