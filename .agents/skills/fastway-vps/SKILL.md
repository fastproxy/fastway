---
name: fastway-vps
description: Deploy, inspect, troubleshoot, or scale a Fastway private gateway on a Linux VPS using the built-in fastway-server CLI. Use for systemd services, worker groups, shared ports, JSON diagnostics, and paired client profiles.
---

# Fastway VPS

Use the Rust `fastway-server` binary. Read the [deployment guide](../../../deploy/private-proxy.en.md#first-deployment) for pairing and [the service guide](../../../deploy/private-proxy.en.md#run-one-service-with-multiple-workers) for migration and recovery.

## Identify the endpoint first

The VPS commands manage Fastway listeners. For an employer's Cisco AnyConnect gateway, use [the client procedure](../../../docs/guide.md#company-vpn). Do not install a server, change firewall rules or copy a company identity to a VPS for that task.

When a user reports a failed route, distinguish a protected company destination from a paired gateway path. Test the VPS with a separate approved target. A company destination is omitted from the local connection list even when the VPN carries traffic.

## Pair a phone

If the gateway receives no test traffic, check the selected Android mode and app coverage before changing the service. Verify that the test app is included using its package name locally. An automatic DIRECT rule in a subscription profile tells you nothing about the paired listener.

For Android, use the [phone procedure](../../../deploy/private-proxy.en.md#pair-an-android-phone). Return only the public client certificate and server CA. Preserve existing identities. For [dual stack](../../../deploy/private-proxy.en.md#dual-stack), check both firewalls and include both IPs in the server certificate. Test each entry independently from the destination family. The phone allows public IPv4 and IPv6 web TCP only. Enabling server UDP cannot change that limit.

When the Android notification switches from rates to the gateway port limit, check the screen state before restarting the service. Verify delivery with a controlled web request and compare byte counts on wake. Keep device names and destination logs out of the report.

## Choose the task

- For a plan, preview the flags locally. Show the listener groups and expected process count. A preview cannot establish host readiness.
- For a status request, use the authorized host and inspect the current service without changing it.
- For several VPS endpoints, validate each pairing separately. Follow [the client grouping procedure](../../../deploy/private-proxy.en.md#combine-paired-gateways). Increasing workers on one host does not add a gateway.
- For `fwp-wg` or `fwp-h3`, use the [dedicated procedure](../../../deploy/privacy.en.md). Keep the private backend off the public network.

## Preview

Run these commands with a local build for a planning request. They read no credentials, contact no hosts and change no files.

```sh
fastway-server plan --unified --workers 2 --json
fastway-server unit --unified --workers 2
fastway-server protocols list --json
fastway-server profile 192.0.2.10 --unified --workers 2
```

The default serves HTTPS on TCP 443. Unified mode adds Hysteria 2 on UDP 443 and the other paired protocols on TCP and UDP 8443. One supervisor starts 1–8 workers per group. Two workers per group means seven processes. Keep application UDP off unless the operator specifies destination ports and opts in on the client.

## Inspect an authorized VPS

Run management commands directly on Linux. From Windows, Linux or macOS, use the operator’s verified SSH alias. For example, `ssh gateway 'sudo -n /usr/local/bin/fastway-server doctor --json'`. Keep host key checking enabled. No management port is needed.

- Start with `status --json` and `config show --json`. A successful query can describe a stopped or missing unit. Check `managed`, `state`, `enabled`, `workers_per_group` and `running_workers`.
- Run `sudo fastway-server config validate --json` for installed credentials and `sudo fastway-server verify --json` for the live binary, arguments, workers and sockets. Check public reachability and paired traffic separately when requested.
- Use `workers list --json`, `protocols list --installed --json` and `logs --lines 30 --json` for detail. Summarize relevant errors. Keep private keys, tokens and raw traffic out of reports.

## Distinguish client cancellation from a service outage

If one download stops, first check whether a new request through the same paired endpoint succeeds. A reset can end one relay while the shared connection remains active. An orderly close can leave the other direction open. Check [client TCP behavior](../../../docs/guide.md#when-a-tcp-transfer-ends) and worker status before considering service changes. Report aggregate counts without real destination names or logs.

## Make the requested change

- For a new host, verify the Linux binary and run `sudo ./fastway-server preflight` with the planned flags. Generate the client key on the device. Send only its CSR. Use `identity issue` on the VPS, then `sudo ./fastway-server install --credentials-dir pair/server` with the same flags. Installation starts and enables one unit. Return only public client files and the `profile IP --installed` YAML.
- For an existing managed unit, use `workers scale N` or `config set` with only the intended changes. Run changes with sudo. Changes restart active groups and disconnect clients. An unchanged plan preserves the PID. `start` and `stop` control the current state. `enable` and `disable` control boot.
- After changes, run `sudo fastway-server doctor --json`. Exit codes 0, 1 and 2 indicate success, operational failure and invalid arguments. Parse `ok` and `error`. Only `logs --follow --json` streams multiple records.
- On interruption or failed rollback, inspect status, logs and the unit before retrying. Preserve credentials, custom units and drop-ins. Report what changed and which checks actually ran.
