# Retired dependency notice for ssr-client-rs 0.1.1

Earlier versions of Fastway used the library from [ssr-client-rs](https://github.com/liangzhaoyuan12/ssr-client-rs), a Rust port of the `ssr-n` C client.
The [former vendored source and its local changes](https://github.com/fastproxy/fastway/tree/18813d886ed1c4da58e384b40048120fe4dfd628/Core/vendor/ssr-client-rs) remain under [GPL-3.0-or-later](LICENSE). Fastway removed the library and its build targets on 2026-12-29. This directory preserves the license and its history.

## Local changes

- On 2026-12-12, Fastway imported a version with `SsrClient::open_session_over`. It accepts a TCP socket supplied by Fastway so the core can bind the connection to the physical interface.
- On 2026-12-26, Fastway updated the local relay to support servers that speak first. For `origin` with `plain`, the relay can send the destination after waiting 40 ms for client data.
- On 2026-12-27, Fastway removed two standalone diagnostics and their Cargo targets, dropped historical test reports, and replaced the upstream README with this packaging note. Tests in the former vendored project used the `ssr_client` binary.

See the [upstream package](https://crates.io/crates/ssr-client-rs/0.1.1) for the original distribution. Fastway's [proxy tests](../../../Tests/Integration/test_core.py) exercise its own integration.
