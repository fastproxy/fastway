# Working on Fastway

Fastway includes native Android and macOS clients, a shared Rust forwarding core and a Linux gateway. Treat network security and performance as release criteria. A faster path must preserve the user's routing choices, authentication, and recovery behavior.

## Android changes

Treat app inclusion and destination routing as separate decisions. Run the [app picker test](Tests/Android/app_routing.py) on a disposable emulator. Check search focus, missing packages, the saved selection and cancellation. Do not publish device inventories.

For the [mobile policy](Core/src/mobile/profile.rs), test both automatic group types and a reimport of the same YAML. Cover absent, false and true legacy flags. Check a suffix, a lookalike, synthetic IPv4 and IPv6 data, global mode and actual TCP and UDP receivers. Missing GeoIP data must reject an edit before any fetch or write. Keep these extra rules out of desktop compilation, manual groups, explicit rules and paired mode. See the [test procedure](docs/benchmarks.md#verify-android-paths-before-comparing-speeds).

| Responsibility | Implementation | Relevant check |
| --- | --- | --- |
| VPN lifecycle, permissions and app selection | [Service](Android/app/src/main/java/org/fastway/android/FastwayVpnService.java), [app selection](Android/app/src/main/java/org/fastway/android/AppRouting.java) | [Subscription emulator test](Tests/Android/subscription.py) |
| Embedded routing and imports | [Mobile core](Core/src/mobile.rs), [profile](Core/src/mobile/profile.rs) | [Import and preview](Tests/Android/import_profile.py) |
| Device identity and gateway transport | [Identity](Android/native/src/identity.rs), [gateway](Android/native/src/gateway.rs) | [Paired gateway](Tests/Android/private.py) |
| ARM64 package | [Gradle](Android/app/build.gradle), [Rust build](Android/build-native.sh) | [APK contents](Tests/Android/check_apk.py) |

Follow the [Android build and verification guide](Android/README.md#build). Test the normal Core feature set and `--features mobile`. Keep debug signing local. Verify that the unsigned release passes the APK content and alignment checks. Use a fresh disposable emulator for the interactive tests. Never authorize a personal phone or uninstall its app during routine checks.

Compare both APKs with the release library from the same build using `check_apk.py --jni`. Verify the signer independently. On the emulator, check the selected receiver with the screen off, then wake the device and check the live notification with speed display enabled. Test cumulative bytes independently of the chart reset after a gap longer than 2.5 seconds.

Keep Android profile mode separate from private pairing. Test actual TCP and UDP recipients. The paired Android gateway currently allows TCP on 80 and 443 to public IPv4 and IPv6 destinations only. Verify blocked traffic while the interface survives a worker failure. Revoking the VPN or killing the process can restore direct access.

## Shared TCP relay

Exercise both 2 KiB and 48 KiB peer windows. The packet worker caps unacknowledged data at 64 KiB and configures a 64 KiB read buffer. Keep each write into ipstack within one MTU. The [mobile relay](Core/src/mobile/flow.rs) separately requests 32 KiB per copy direction. Compare bulk throughput, small requests and idle allocations [under the same conditions](docs/benchmarks.md#android-023-on-a-local-vpn).

The Android VPN and macOS TUN both enter [the packet worker](Tunnel/src/lib.rs). Run the [TCP regression tests](docs/benchmarks.md#tun-packet-worker) after changing `ipstack`, packet handling or cancellation. Check the [Android JNI dependencies](Android/native/Cargo.toml) and [Tunnel lockfile](Tunnel/Cargo.lock) together.

- Respect the TCP receive window and resume after it opens.
- Distinguish a reset from an orderly close. Release a stalled relay on reset and drain buffered data on a normal close.
- Start the 60-second idle timer only after one direction closes. Count successful byte transfers in either direction as progress.
- Verify proxy-side cleanup separately from VPN recovery. Only run the [Android cancellation fixture](Tests/Android/subscription.py) on a disposable emulator.

For an Android version change, compare `versionName` and `versionCode` in [Gradle](Android/app/build.gradle) with the packaged manifest. Keep the JNI crate version in sync with `versionName`. Inspect normal, round and monochrome icon resources when changing the launcher.

## Company VPN changes

| Responsibility | Implementation | Verify |
| --- | --- | --- |
| Local settings, certificate paths and session UI | [CompanyVPN.swift](Sources/FastwayCore/CompanyVPN.swift), [CompanyVPNPage.swift](Client/Packages/FastwayKit/Sources/CompanyVPNFeature/CompanyVPNPage.swift) | [Swift tests](Tests/FastwayTests/CompanyVPNTests.swift) |
| Prefix matching, DNS and flow policy | [Routes](Core/src/company/routes.rs), [DNS](Core/src/company/routes/dns.rs), [routing](Core/src/state/company.rs) | [Policy tests](Core/src/state/company/tests.rs), [TUN cases](Core/src/tun/tests/company.rs) |
| OpenConnect process, physical egress and gateway login | [Supervisor](Core/src/openconnect.rs), [gateway](Core/src/openconnect/gateway.rs), [bridge](Core/src/openconnect/bridge.rs) | [Loopback integration](Tests/Integration/test_company_vpn.py) |

Keep the company target list independent of subscription refresh and gateway selection. Test both a literal IPv4 address and a hostname. A failed login, missing VPN DNS or lost gateway must never send the protected hostname to ordinary DNS, a subscription or a private standby. Preserve explicit rejection and conflicting direct rules. End the previous VPN login on a TUN uplink change.

Use temporary identities and the [OpenConnect loopback procedure](docs/benchmarks.md#verify-company-routing-before-measuring-latency). Check the test count for skips if the external executable is missing. Do not publish `company-vpn.json`, credentials, certificate paths, internal names or packet captures. Traffic totals include the tunnel. Company destinations stay out of `/connections`.

## Choose a verification path

- For a routing change, start with [adaptive selection](Core/src/state/adaptive.rs), [probe tests](Core/src/state/probes/tests/adaptive.rs) and [provider refresh](Core/src/state/providers.rs). Test the chosen node, failed attempts and the peers that saw the destination.
- For a profile edit, check the app's [engine session](Sources/FastwayCore/EngineSession.swift) and the core's [import code](Core/src/import.rs). Confirm that a rejected edit leaves the previous configuration usable.
- For a documentation change, use the [documentation index](docs/README.md). Verify relative links and shell syntax. Keep old measurements tied to their source revisions. Use the current guide for defaults.

## Find the owner

| Area | Start here |
| --- | --- |
| SwiftUI windows, menu bar, and settings | `Client/App/`, `Client/Packages/FastwayKit/Sources/MenuBarFeature/`, `Client/Packages/FastwayKit/Sources/SettingsFeature/` |
| Profiles, the core process, proxy settings, and TUN sessions | `Sources/FastwayCore/` |
| Recovery after the app exits | `Sources/FastwayRecovery/`, `Tests/Recovery/` |
| Profile parsing, subscription formats, routing, and probes | `Core/src/config.rs`, `Core/src/subscription.rs`, `Core/src/subscription/formats.rs`, `Core/src/state/` |
| TCP relay, outbound protocols, and control API | `Core/src/proxy.rs`, `Core/src/outbound.rs`, `Core/src/control.rs` |
| Application UDP and TUN flows | `Core/src/proxy/udp.rs`, `Core/src/state/datagrams.rs`, `Core/src/tun.rs`, `Shared/tun_flow.rs`, `Tunnel/src/packets.rs` |
| Local configuration imports, rule data and process matching | `Sources/FastwayCore/ProfileImport.swift`, `Sources/FastwayScript/`, `Core/src/import.rs`, `Core/src/ruledata/`, `Core/src/process/` |
| Private transport selection and traffic classification | `Core/src/state/private.rs`, `Core/src/state/private/traffic.rs`, `Client/Packages/FastwayKit/Sources/PrivateServerFeature/PrivateServerPage.swift` |
| TUN recovery and local event history | `Client/Packages/FastwayKit/Sources/Session/SessionStore.swift`, `Sources/FastwayCore/TunnelEvents.swift`, `Tests/FastwayTests/TunnelRecoveryTests.swift` |
| Packaging, bundled rule data and notices | `scripts/package-app.sh`, `scripts/package-linux.py`, `scripts/bundle-rules.py`, `scripts/distribution-notices.py` |
| Privileged macOS helper, routes, and DNS | `Tunnel/src/` |
| Private gateway, VPS management and device identities | `Server/src/admin.rs`, `Server/src/admin/`, `Server/src/unified.rs`, `scripts/issue-identity.sh`, `deploy/`, [Fastway VPS skill](.agents/skills/fastway-vps/SKILL.md) |
| Private Hysteria 2 client, listener, and loopback tests | `Core/src/outbound/mtls/hysteria2.rs`, `Server/src/tunnel/hysteria2.rs`, `Tests/Integration/test_private_hysteria2.py` |
| Private connection quality and handshake pacing | `Core/src/state/quality.rs`, `Core/src/outbound/mtls/pacing.rs`, `Client/Packages/FastwayKit/Sources/OverviewFeature/OverviewPage.swift` |

The Swift packages, Android Gradle project and Rust crates build separately. Run Cargo inside the relevant crate so rustup reads its toolchain file. Keep the Cargo lockfiles for Core, Server, Tunnel and Android/native. Change vendored sources only for a specific compatibility need. Preserve their notices and record local changes.

## Protect the network path

- Keep the mixed proxy on loopback. Protect TCP control with its session token and Unix control with restrictive file permissions. These controls protect different endpoints.
- Preserve TLS 1.3 mutual authentication and server IP verification for `fastway-mtls`. Keep keys out of profiles. Never load a device identity from a subscription.
- Keep `type: hysteria2` separate from `type: fastway-mtls` with `network: hysteria2`. Private Hysteria 2 requires one local node and disallows standby and TCP fallback. When the profile omits groups, create a manual `select` group. Verify certificate expiry, session replacement with an active stream, and failure without replay.
- Keep WireGuard pairing local and separate from TLS credentials. Apply traffic-based routing only to new flows that match the private route. Preserve explicit direct and reject rules in rule mode.
- Check UDP forwarding independently of the transport used to reach the node. For private TLS transports, require both the node opt-in and a gateway destination port allowed by the operator.
- Run local import scripts only after explicit selection. Keep the preview separate from saving the profile. Never execute scripts from subscriptions.
- Preserve the server's destination checks after DNS resolution. A certificate error or an authenticated CONNECT denial must not trigger standby. Test expiry on both new and active connections.
- Respect explicit rules, pinned nodes, and ordered fallback. Do not silently switch to `DIRECT`. A second dial can disclose the destination. Send application bytes only to the winning path and never replay a request.
- Bound concurrent work, retries, probes, connection pools, and idle time. Document changes to which hosts receive traffic and how to opt out. Do not promise anonymity, uninterrupted access, or protection from bans.
- Keep profile writes locked and recoverable. Restore only settings owned by the session. Verify TUN routes before publishing DNS and clean up on failure.
- Use synthetic profiles and loopback peers. Never put a real subscription URL, key, control token, cache, or unredacted network trace in tests, logs, issues, or commits.

## Verify the change

Run checks locally before pushing. For the [dual-stack gateway](deploy/private-proxy.en.md#dual-stack), test the entry and destination families independently. Use [loopback peers](Tests/Integration/test_private_dual_stack.py) to check the authenticated winner, address fallback, certificate rejection and UDP delivery. Verify that no destination is sent to the losing connection.

```sh
bash Tests/Android/traffic_history.sh
python3 -B -m unittest discover -s Tests/Integration -p 'test_private_dual_stack.py' -v
```

Use JDK 17 for the chart test. The integration command needs the release binaries and Python environment described below.

For multiple subscriptions and gateways, build the release binaries below, export `FASTWAY_CORE_EXECUTABLE` and use the activated Python environment. Run the focused checks before the full suite.

```sh
python3 -B -m unittest discover -s Tests/Integration -p 'test_adaptive.py' -v
python3 -B -m unittest discover -s Tests/Integration -p 'test_provider_refresh.py' -v
python3 -B -m unittest discover -s Tests/Integration -p 'test_private_paths.py' -v
```

An adaptive group must keep subscription and private nodes separate. Check failures without replay, recovery after a successful probe, and provider-specific pins after a name collision. Verify both the rule-selected route and the actual receiver.

Run commands from the repository root. Start with the affected tests. For a full macOS check, use an Apple silicon Mac running macOS 26 or later, Xcode 27, XcodeGen, rustup, OpenSSL 3, and a Python build with TLS 1.3 support. Install the HTTP/2 test dependency in a local virtual environment.

```sh
python3 -m venv .build/verify-python
source .build/verify-python/bin/activate
python3 -m pip install 'h2==4.3.0'
```

For gateway changes, build the release binaries below and run the affected `Tests/Integration/test_private_*.py` files on loopback. The full suite also covers the TCP and UDP services sharing a port.

```sh
for crate in Core Tunnel Server; do
    (cd "$crate" && cargo fmt --check &&
        cargo clippy --locked --all-targets -- -D warnings &&
        cargo test --locked) || exit 1
done
SIGNING_IDENTITY=- ./scripts/build-app.sh release
(cd Server && cargo build --release --locked)
SIGNING_IDENTITY=- ./scripts/package-app.sh
export FASTWAY_CORE_EXECUTABLE="$PWD/dist/Fastway.app/Contents/MacOS/fastway-core"
swift test --package-path Client/Packages/FastwayKit
swift test --package-path Client/Packages/FastwayKit -c release
swift test
swift test -c release --scratch-path .build/ReleaseTests
bash Tests/Recovery/test.sh
python3 -B -c 'import ssl; assert ssl.HAS_TLSv1_3'
python3 -B -m unittest discover -s Tests/Integration -v
python3 -B scripts/verify-core.py "$FASTWAY_CORE_EXECUTABLE" --verify-refresh
```

For packaging changes, expand the installer in a temporary directory and repeat the integration tests with its bundled core. Check bundled rule hashes, notices and licenses. See [offline builds](docs/guide.md#local-installer) for cache settings.

Set `OPENSSL` to the OpenSSL 3 executable when needed. If the TLS 1.3 check fails, switch to a Python build with TLS 1.3 support. The `OPENSSL` variable does not change Python's SSL library.

Check the test output for skips. The live tests in `SessionTests.swift` and `TunnelIntegrationTests.swift` can change system settings or install a privileged service. Leave their flags unset unless the user requests a live run on an isolated Mac. Server deployment and Pi migration also change real systems.

`Server/tests/admin.rs` installs and changes a real unit. Run it as root only in a fresh, disposable Linux VM with systemd and only the loopback interface. From `Server/` in that guest, run `FASTWAY_DISPOSABLE_VM=1 cargo test --locked --test admin -- --ignored`. Discard the VM afterwards.

For a performance change, run the [matching benchmark](docs/benchmarks.md) on release builds with the same workload and network. Record both revisions, successful requests, errors, sample count, median, and spread. Check the actual route and transferred data. Separate local control overhead, loopback forwarding, and real network latency.

Keep [the English README](README.md) and [the Chinese README](README.zh-CN.md) in sync. Update the relevant guides and tests when defaults, supported protocols, traffic destinations, or setup commands change. Report checks you could not run. Branch pushes and pull requests do not run Actions. Only push a `macos-*` tag for an authorized release.
