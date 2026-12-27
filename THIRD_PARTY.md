# Third-party software

The [Fastway license](LICENSE) covers original Fastway material. It does not replace the licenses of dependencies or third-party sources. The following components need particular attention when packaging Fastway.

| Component | Used by | License and source |
| --- | --- | --- |
| `ssr-client-rs` 0.1.1 | `fastway-core` | [GPL-3.0-or-later](Core/vendor/ssr-client-rs/LICENSE). The [vendored copy](Core/vendor/ssr-client-rs/README.md) includes local changes. |
| `socks5-impl` 0.10.3 | `fastway-tunnel` through `tun2proxy` 0.8.7 | [GPL-3.0-or-later](https://crates.io/crates/socks5-impl/0.10.3). See the [locked dependency graph](Tunnel/Cargo.lock). |
| `xray-rust` | Protocol adapters in `fastway-core` | [MPL-2.0 at the pinned revision](https://github.com/aimalygin/xray-rust/blob/5696d0200062797924f8c469d39d656a34c3bbbf/LICENSE). The [Fastway compatibility crate](Core/vendor/xray-proxy-compat/) wraps the upstream proxy crate. |

## Before redistribution

[MITNC-1.0 section 2](LICENSE) excludes certain recipients. [GPLv3 sections 5, 6, and 10](https://opensource.org/license/gpl-3.0) cover distribution of combined works, corresponding source, and further restrictions. If the GPL applies to a combined work, the MITNC exclusion conflicts with those requirements. Resolve that conflict before distributing the affected binaries or a bundle containing them. Including this notice alone does not resolve it.

The table highlights specific dependencies. For a complete inventory, run the following command for each target you plan to distribute. Check upstream license files and notices as well as the metadata.

```sh
for crate in Core Tunnel Server; do
    (cd "$crate" && cargo metadata --format-version 1 --locked)
done
```
