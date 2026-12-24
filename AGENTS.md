# Notes for agents and contributors

The plug-in host: VST3 and Audio Unit plug-ins in a helper process, so that a crash there does not reach the app.

Read [README.md](README.md) first: it says what exists today and what is planned. Do not use or document a planned API.

## Rules

- **The audio callback never allocates, frees, locks, waits or makes a system call.** Build what it needs beforehand and hand it over.
- **Expect the plug-in to fail.** Each new path has an answer for a crash, a hang and a wrong reply.
- **Unsafe code stays in the crates that talk to the system.** Each block has a safety comment.
- **The protocol has a version.** A changed layout raises it.
- **A change comes with the test that fails without it.**

## Before you push

```sh
cargo fmt --all -- --check
cargo test -p summoner-proto -p summoner-plugin -p summoner-rt -p summoner -p summoner-scan -p summoner-testkit -p summoner-sys-ui -p summoner-proc --locked --no-fail-fast -- --test-threads 2
```

These are the commands of [the CI workflow](.github/workflows/ci.yml). `rust-toolchain.toml` pins the Rust version, and `rustup` installs it on first use.

That is the set CI runs on Linux. The host crates also need the lab plug-ins, built from the pinned VST3 SDK with `tools/build-plugins.sh`; it needs Ninja. On macOS, with the plug-ins built, the whole workspace runs:

```sh
tools/build-plugins.sh --fetch
SUMMONER_REQUIRE_LAB_PLUGINS=1 cargo test --workspace --locked --no-fail-fast --features summoner-host/test-hooks,summoner-proc/test-hooks -- --test-threads 2
```

`--fetch` downloads the SDK. The Windows steps are in the workflow.
