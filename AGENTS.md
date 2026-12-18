# AGENTS.md

Rust tutorial: small, simple examples, one crate per app in a Cargo workspace. Keep each app's logic in its library
target, with a thin `main.rs`, and keep the plain tutorial style.

- Rust edition 2024 on the stable version pinned in `rust-toolchain.toml`.
- Package settings, dependency versions and lints are shared from the root `Cargo.toml`.
- No `unsafe` code, and no dependency that an app doesn't use. Commit `Cargo.lock`.

## Checks

Formatting, clippy with warnings as errors and the tests, in a container, also run by GitHub Actions:

```sh
./check
```

Run it before finishing any change.
