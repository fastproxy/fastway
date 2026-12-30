use std::{
    io::Read,
    net::{IpAddr, Ipv6Addr},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use bytes::Buf;

use super::{Behavior, Ips, MAX_ENTRIES, MAX_PROFILE, RuleSet, index::DomainBuilder};

pub(super) fn parse(behavior: Behavior, data: &[u8]) -> Result<RuleSet> {
    let mut reader = zstd::Decoder::new(data)?;
    reader.window_log_max(25)?;
    let mut bytes = Vec::new();
    reader
        .take((MAX_PROFILE + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_PROFILE, "MRS data is too large");
    let mut input = bytes
        .strip_prefix(b"MRS\x01")
        .context("invalid MRS header")?;
    let kind = input.try_get_u8()?;
    ensure!(
        matches!(
            (kind, behavior),
            (0, Behavior::Domain) | (1, Behavior::Ipcidr)
        ),
        "MRS behavior mismatch"
    );
    let count = input.try_get_u64()?;
    ensure!(
        (1..=MAX_ENTRIES as u64).contains(&count),
        "invalid MRS count"
    );
    let _extra = block(&mut input, 1)?;
    ensure!(input.try_get_u8()? == 1, "unsupported MRS payload version");
    let result = if kind == 0 {
        let leaves = block(&mut input, 8)?;
        let tree = block(&mut input, 8)?;
        let labels = block(&mut input, 1)?;
        RuleSet::Domains(Arc::new(domains(leaves, tree, labels)?))
    } else {
        let entries = block(&mut input, 32)?;
        let mut ranges = Vec::with_capacity(entries.len() / 32);
        for chunk in entries.as_chunks::<32>().0 {
            let mut buf = chunk.as_slice();
            let first = IpAddr::V6(Ipv6Addr::from(buf.get_u128())).to_canonical();
            let last = IpAddr::V6(Ipv6Addr::from(buf.get_u128())).to_canonical();
            ensure!(
                first.is_ipv4() == last.is_ipv4() && first <= last,
                "invalid MRS range"
            );
            ranges.push((first, last));
        }
        RuleSet::Ips(Arc::new(Ips::ranges(ranges, false)?))
    };
    ensure!(input.is_empty(), "trailing MRS data");
    Ok(result)
}

fn block<'a>(input: &mut &'a [u8], width: usize) -> Result<&'a [u8]> {
    let size = usize::try_from(input.try_get_u64()?)?
        .checked_mul(width)
        .context("oversized MRS block")?;
    input.split_off(..size).context("truncated MRS block")
}

fn bit(words: &[u8], i: usize) -> Result<bool> {
    let offset = i / 64 * 8 + (7 - (i / 8) % 8);
    Ok(words.get(offset).context("truncated MRS bitmap")? & (1 << (i % 8)) != 0)
}

// MRS stores a breadth-first trie of reversed names. A zero introduces a
// child, a one ends the current node, and a separate bit marks each terminal.
fn domains(leaves: &[u8], tree: &[u8], labels: &[u8]) -> Result<super::Domains> {
    let nodes = labels.len() + 1;
    ensure!(
        leaves.len() == nodes.div_ceil(64) * 8 && tree.len() == (nodes * 2 - 1).div_ceil(64) * 8,
        "invalid MRS bitmap lengths"
    );
    let mut parents = Vec::<u32>::with_capacity(nodes);
    parents.push(0);
    let mut pos = 0;
    let mut domains = DomainBuilder::default();
    let mut name = Vec::new();
    let mut total = 0;
    let mut entries = 0;
    for node in 0..nodes {
        ensure!(node < parents.len(), "disconnected MRS trie");
        if bit(leaves, node)? {
            entries += 1;
            name.clear();
            let mut idx = node;
            while idx != 0 {
                ensure!(name.len() < 1024, "oversized MRS domain");
                name.push(labels[idx - 1]);
                idx = parents[idx] as usize;
            }
            total += name.len();
            ensure!(
                total <= MAX_PROFILE * 2 && entries <= MAX_ENTRIES * 2,
                "oversized MRS domain list"
            );
            let raw = std::str::from_utf8(&name)?;
            domains.pattern(raw.strip_prefix('+').unwrap_or(raw))?;
        }
        while !bit(tree, pos)? {
            ensure!(parents.len() < nodes, "invalid MRS child");
            parents.push(node as u32);
            pos += 1;
        }
        pos += 1;
    }
    domains.build()
}
