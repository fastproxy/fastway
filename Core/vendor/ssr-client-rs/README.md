# ssr-client-rs 0.1.1

Fastway uses the library from [ssr-client-rs](https://github.com/liangzhaoyuan12/ssr-client-rs), a Rust port of the `ssr-n` C client.
This directory, including local changes, remains under [GPL-3.0-or-later](LICENSE).

## Local changes

- On 2026-12-12, Fastway imported a version with `SsrClient::open_session_over`. It accepts a TCP socket supplied by Fastway so the core can bind the connection to the physical interface.
- On 2026-12-26, Fastway updated [the local relay](src/local/mod.rs) to support servers that speak first. For `origin` with `plain`, the relay can send the destination after waiting 40 ms for client data.
- On 2026-12-27, Fastway removed two standalone diagnostics and their Cargo targets, dropped historical test reports, and replaced the upstream README with this packaging note. The integration tests still use the `ssr_client` binary.

See the [upstream package](https://crates.io/crates/ssr-client-rs/0.1.1) for the original distribution. Fastway's [proxy tests](../../../Tests/Integration/test_core.py) exercise its own integration.
