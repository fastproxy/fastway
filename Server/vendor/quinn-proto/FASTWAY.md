# Fastway changes to quinn-proto 0.11.19

The upstream crates.io archive has SHA-256 digest
`0e750cca55fe4f0439a15d0bb529da9651e79993e8e72c61a899a36d462befbe`.
The gateway uses the source and manifests under the original MIT or Apache-2.0 license.
The client uses its existing QUIC dependencies.

Quinn exposes packet loss counters but does not expose the number of STREAM payload bytes sent again. Fastway needs separate counters for these measurements.

- `src/connection/send_buffer.rs` exposes whether the next range comes from the retransmission queue.
- `src/connection/streams/state.rs` adds the selected range length to a saturating, connection-wide counter when writing a retransmitted STREAM frame. This counts split ranges at their actual lengths. An empty FIN adds zero.
- `src/connection/stats.rs` and `src/connection/mod.rs` expose that counter as `PathStats.retransmitted_stream_bytes`. The counter follows the lifetime of the connection. The private gateway disables migration and early data.

This excludes headers, ACKs, CRYPTO data, control frames, duplicate requests and bytes queued for retransmission but never serialized. The count is taken before UDP transmission and does not measure delivery. Preserve the two license files and recheck the selection order in SendBuffer::poll_transmit on upgrade.
