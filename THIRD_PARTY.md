# Third-party licenses and distribution checks

[MIT + No Claude 1.0](LICENSE) applies to Fastway's own material. Dependencies and rule data retain their individual terms. Preserve the notices with the files you distribute.

| Artifact | Check before distribution |
| --- | --- |
| Android APK | Check `assets/LICENSE`, `assets/THIRD-PARTY.txt` and the bundled rule data in the final archive. |
| macOS app or installer | Inspect `Contents/Resources/ThirdParty.txt` in the packaged app and verify the bundled geographic data. |
| Linux core | Generate the core notices for the binary's target triple. Include any separately supplied data licenses. |
| Linux gateway | Generate gateway notices from the Server lockfile. The administration CLI ships in the same binary. |

Use the [notice generator](scripts/distribution-notices.py) for the full dependency inventory. The table below highlights components with additional context. Mihomo is a separate reference executable supplied by the tester. Fastway does not bundle it.

## Android build inputs

The [standard Android route policy](Core/src/mobile/profile.rs) uses the bundled GeoIP data to classify literal IP addresses. Check the data hashes and notices together when changing the bundle. The [app picker](Android/app/src/main/java/org/fastway/android/AppRoutingActivity.java) loads launcher icons from installed packages at runtime. Those icons are outside the APK asset inventory.

The [Android build](Android/build-native.sh) links Core with the mobile feature and the Tunnel packet worker into `libfastway_android.so`. Use the [Android lockfile](Android/native/Cargo.lock) for the JNI and networking dependency graph. The standalone Linux inventory does not describe this binary.

The Gradle wrapper pins its distribution checksum in [gradle-wrapper.properties](Android/gradle/wrapper/gradle-wrapper.properties). Keep the wrapper notices with its scripts. [Compare the packaged JNI library](Android/README.md#check-the-package--核对安装包) with the ARM64 output of the same Cargo build. Gradle preserves the bytes stripped by Cargo. The wrapper checksum covers the Gradle download only.

## Shared packet dependencies

The Android JNI library links the [Tunnel crate](Tunnel/Cargo.toml). Android and macOS TUN now use `ipstack` 1.1.1 for TCP and `etherparse` 0.21.2 for packet processing. Check both [Android](Android/native/Cargo.lock) and [Tunnel](Tunnel/Cargo.lock) when reproducing a build. The Android app version and these dependency versions advance independently.

Verify that the generated APK notices match the locked runtime graph. Keep the license files alongside the rule data when packaging. The [adaptive launcher icon](Android/app/src/main/res/mipmap-anydpi/ic_launcher.xml) uses a local vector foreground and two color resources.

## External OpenConnect executable

The macOS [company VPN feature](docs/guide.md#company-vpn) launches a separately installed [OpenConnect](https://www.infradead.org/openconnect/) process. The app and installer do not ship that executable. Install it locally for the [loopback tests](docs/benchmarks.md#verify-company-routing-before-measuring-latency). The executable's own dependencies are outside the Cargo inventory below.

For a test report, record the OpenConnect version and the number of executed cases. Exclude usernames, installation paths, certificate contents and company endpoints. A build that adds an executable to a package must also review the executable's distribution terms and notices.

## Code and geographic data

| Component | Where it is used | License and source |
| --- | --- | --- |
| `ipstack` 1.1.1 | Userspace TCP for the Android and macOS TUN worker | [Apache-2.0](https://crates.io/crates/ipstack/1.1.1) |
| `etherparse` 0.21.2 | TUN UDP packet parsing and replies | [MIT or Apache-2.0](https://crates.io/crates/etherparse/0.21.2) |
| `hickory-proto` 0.26.4 | TUN virtual DNS messages | [MIT or Apache-2.0](https://crates.io/crates/hickory-proto/0.26.4) |
| `shadowsocks-crypto` 0.8.0 | Shared client and gateway stream implementation | [MIT](https://crates.io/crates/shadowsocks-crypto/0.8.0) |
| `maxminddb` 0.35.0 | Optional local Country.mmdb reader | [ISC](https://crates.io/crates/maxminddb/0.35.0). Supply your own database under its applicable terms. |
| `xray-rust` | Protocol adapters in the core | [Source at the pinned revision](https://github.com/aimalygin/xray-rust/tree/5696d0200062797924f8c469d39d656a34c3bbbf) including [MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/) components. The [local compatibility crate](Core/vendor/xray-proxy-compat/) wraps the unmodified upstream proxy crate. |
| `quinn-proto` | Private gateway | [Source and local changes](Server/vendor/quinn-proto/FASTWAY.md). The gateway notices include both upstream licenses and this change record. |
| [V2Fly GeoIP](https://github.com/v2fly/geoip) | Unmodified `geoip.dat` in release apps | [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). IP geolocation by [DB-IP](https://db-ip.com/) under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). |
| [V2Fly domain-list-community](https://github.com/v2fly/domain-list-community) | Unmodified `dlc.dat` named `geosite.dat` | [MIT](https://github.com/v2fly/domain-list-community/blob/20261229055302/LICENSE) |

The app's `Contents/Resources/ThirdParty.txt` lists the locked crates, sources and license texts. `Contents/Resources/Rules/NOTICE.txt` lists the exact data release URLs and SHA-256 hashes. The release app includes both data licenses. Keep these notices with redistributions and make the corresponding source for covered MPL files available to recipients.

## ShadowsocksR

Fastway implements the public SSR stream formats in [Core](Core/src/outbound/ssr.rs) with the [shared record codec](Shared/private_ss.rs). The new cipher dependencies and their selected licenses appear in each binary's notices. For AES-CFB with ticket obfuscation, the client uses the buffered interface from [RustCrypto cfb-mode 0.9.1](https://crates.io/crates/cfb-mode/0.9.1). Some legacy ciphers require the `cipher` 0.4 API, so the build also retains `cfb-mode` 0.8.2. The [kisaseed 0.1.3 manifest](https://docs.rs/crate/kisaseed/0.1.3) offers MIT or Apache-2.0. Its registry package lacks the license text, so the notice generator supplies Apache-2.0.

For protocol comparison and separate loopback tests we used the [early](https://github.com/shadowsocksrr/shadowsocksr/tree/a440a726f6d3a25fe2eeac94786580f462a314a7) and [later](https://github.com/shadowsocksrr/shadowsocksr/tree/b365980a82d7309f4ed368c6bd958ee080cdd37b) Python peers. Their file headers credit clowwindy and breakwa11 under Apache-2.0. Synthetic vectors in the [authentication](Core/src/outbound/ssr/auth/tests.rs), [cipher](Core/src/outbound/ssr/cipher.rs) and [auth chain](Core/src/outbound/ssr/chain/tests.rs) tests were generated with Python, OpenSSL, PyCryptodome and those reference peers. The test adapter uses [Shadowsocks AEAD framing](https://shadowsocks.org/doc/aead.html) and [PyCryptodome](https://www.pycryptodome.org/src/cipher/chacha20_poly1305). The adapter can also serve the original Fastway `verify_simple` and `auth_simple` layouts for the separate `--fastway-legacy` check. The reference implementations, PyCryptodome, and Mihomo run outside Fastway. They are absent from the app and gateway packages.

## Reproducing the checks

```sh
mkdir -p .build
python3 -B scripts/distribution-notices.py --android --target aarch64-linux-android --output .build/android-notices.txt
python3 -B scripts/distribution-notices.py --output .build/app-notices.txt
python3 -B scripts/distribution-notices.py --core --target aarch64-unknown-linux-musl --output .build/core-notices.txt
python3 -B scripts/distribution-notices.py --gateway --target x86_64-unknown-linux-gnu --output .build/gateway-notices.txt
```

Use the actual target triple for each binary. The check traverses normal and build dependencies from locked Cargo metadata with all features enabled. Unknown license identifiers, unreviewed local packages and missing notice texts stop packaging. Review the actual sources, data rights and redistribution terms for your release. Automated checks cannot settle legal questions.

## Earlier versions

Earlier versions linked `ssr-client-rs` and pulled `socks5-impl` through `tun2proxy`. The recipient restrictions in the Fastway license raised a [GPLv3 distribution issue](https://opensource.org/license/gpl-3.0). The current Core, Tunnel and Server builds remove those dependencies. The [historical notice and license](docs/notices/ssr-client-rs/README.md) remain available for previous versions. Rebuild all binaries and the installer together. These changes do not relicense old packages.
