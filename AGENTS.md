# Notes for agents and contributors

Audio media: WAV and AIFF, a sample store, streaming from disk and recording that survives a crash.

Read [README.md](README.md) first: it says what exists today and what is planned. Do not use or document a planned API.

## Rules

- **The audio callback never allocates, frees, locks, waits or makes a system call.** Build what it needs beforehand and hand it over.
- **A take is never lost.** Recording is tested against a disk that stops at every operation.
- **Damaged files never panic.** They give what they still have, or a reason.
- **A changed lock-free part needs its loom model.**
- **A change comes with the test that fails without it.**

## Before you push

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
cargo test --workspace --locked --no-fail-fast
```

These are the commands of [the CI workflow](.github/workflows/ci.yml). `rust-toolchain.toml` pins the Rust version, and `rustup` installs it on first use.

For the concurrent parts, and for the tests in Chrome (with the target `wasm32-unknown-unknown` installed):

```sh
RUSTFLAGS="--cfg loom" cargo test -p scriptorium-store -p scriptorium-stream -p scriptorium-record --lib --release --locked loom
node tools/web-test.mjs --locked --lib --tests
```
