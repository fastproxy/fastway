use std::{fs, net::IpAddr, os::unix::fs::symlink, path::PathBuf};

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

struct Assets(PathBuf);

impl Assets {
    fn new() -> Self {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), bytes).unwrap();
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn provider(config: &str) -> RuleProvider {
    parse_yaml(config.as_bytes()).unwrap()
}

fn ip(value: &str) -> IpAddr {
    value.parse().unwrap()
}

#[test]
fn a_refresh_shares_the_profile_database_until_reload() -> Result<()> {
    let dir = Assets::new();
    dir.write("geoip.yaml", "AB: [192.0.2.0/24]\nCD: [192.0.3.0/24]\n");
    let mut snapshot = Geo::new(&dir.0, None, None);
    let first = snapshot.ip("AB")?;
    let mut refresh = snapshot.clone();
    fs::remove_file(dir.0.join("geoip.yaml"))?;
    assert!(std::sync::Arc::ptr_eq(&first, &refresh.ip("ab")?));
    assert!(refresh.ip("CD")?.matches(ip("192.0.3.5")));
    assert!(Geo::new(&dir.0, None, None).ip("CD").is_err());
    Ok(())
}

#[test]
fn inline_domains_distinguish_exact_suffix_and_wildcards() -> Result<()> {
    let list = provider(
        "type: inline\nbehavior: domain\npayload: [exact.test, '+.suffix.test', '.sub.test', '*.wild.test', 'img.*.test']",
    );
    let RuleSet::Domains(domains) = list.load(Path::new("."), None)? else {
        panic!()
    };
    for name in [
        "EXACT.test.",
        "suffix.test",
        "a.b.suffix.test",
        "a.b.sub.test",
        "a.wild.test",
        "img.cdn.test",
    ] {
        assert!(domains.matches(name), "{name}");
    }
    for name in [
        "x.exact.test",
        "badsuffix.test",
        "sub.test",
        "wild.test",
        "a.b.wild.test",
        "img.test",
    ] {
        assert!(!domains.matches(name), "{name}");
    }
    Ok(())
}

#[test]
fn file_networks_index_overlaps_and_reject_bad_updates() -> Result<()> {
    let dir = Assets::new();
    fs::create_dir(dir.0.join("rules"))?;
    dir.write(
        "rules/test.yaml",
        "payload: [192.0.2.0/24, 192.0.2.10/32, '2001:db8::/32']",
    );
    let list = provider("type: file\nbehavior: ipcidr\npath: ./rules/test.yaml");
    let RuleSet::Ips(ips) = list.load(&dir.0, None)? else {
        panic!()
    };
    dir.write("rules/test.yaml", "payload: [192.0.2.0/24, '::1/129']");
    assert!(list.load(&dir.0, None).is_err());
    for name in ["192.0.2.0", "192.0.2.255", "2001:db8::17"] {
        assert!(ips.matches(ip(name)), "{name}");
    }
    for name in ["192.0.1.255", "192.0.3.0", "2001:db9::"] {
        assert!(!ips.matches(ip(name)), "{name}");
    }
    Ok(())
}

#[test]
fn remote_data_requires_explicit_input_and_preserves_classical_predicates() -> Result<()> {
    let dir = Assets::new();
    let list = provider(
        "type: http\nbehavior: classical\nformat: text\npath: rules.txt\nurl: http://127.0.0.1/rules\ninterval: 1",
    );
    assert!(list.is_remote());
    assert_eq!(list.interval(), Duration::from_secs(60));
    assert!(list.load(&dir.0, None).is_err());
    dir.write("rules.txt", "DOMAIN,exact.test");
    let RuleSet::Classical(local) = list.load(&dir.0, None)? else {
        panic!()
    };
    assert_eq!(local, ["DOMAIN,exact.test"]);
    let bytes = b"# sample\nIP-CIDR,192.0.2.0/24,no-resolve\n// note\n AND,((NETWORK,tcp),(DST-PORT,53))\r\n";
    let RuleSet::Classical(remote) = list.load(&dir.0, Some(bytes))? else {
        panic!()
    };
    assert_eq!(
        remote,
        [
            "IP-CIDR,192.0.2.0/24,no-resolve",
            "AND,((NETWORK,tcp),(DST-PORT,53))"
        ]
    );
    assert!(list.load(&dir.0, Some(b"# no data")).is_err());
    assert!(list.load(&dir.0, Some(&[0xff])).is_err());
    Ok(())
}

#[test]
fn reject_invalid_sources_and_paths_even_with_valid_data() -> Result<()> {
    let dir = Assets::new();
    dir.write("valid", "payload: [exact.test]");
    symlink(dir.0.join("valid"), dir.0.join("link"))?;
    symlink(&dir.0, dir.0.join("nested"))?;
    File::create(dir.0.join("large"))?.set_len(MAX_PROFILE as u64 + 1)?;
    for path in ["../valid", "/valid", "link", "nested/valid", "large", "."] {
        let list = provider(&format!("type: file\nbehavior: domain\npath: {path}"));
        assert!(list.load(&dir.0, None).is_err(), "{path}");
    }
    for source in [
        "type: inline",
        "type: http\nurl: file:///valid",
        "type: file\npath: valid\nurl: https://127.0.0.1",
        "type: http\nurl: https://user@127.0.0.1",
    ] {
        let list = provider(&format!("behavior: domain\n{source}"));
        assert!(list.validate().is_err());
    }
    assert!(
        parse_yaml::<RuleProvider>(
            b"type: http\nbehavior: domain\nurl: http://127.0.0.1\nproxy: private"
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn missing_or_malformed_geo_assets_cannot_silently_skip_rules() -> Result<()> {
    let dir = Assets::new();
    let mut geo = Geo::new(&dir.0, None, None);
    let private = geo.ip("PRIVATE")?;
    assert!(private.matches(ip("127.0.0.1")));
    assert!(private.matches(ip("fc00::1")));
    assert!(!private.matches(ip("192.0.2.1")));
    assert!(geo.ip("ZZ").is_err());
    assert!(geo.site("test").is_err());
    dir.write("geoip.dat", [10, 255, 255]);
    dir.write("geoip.yaml", "ZZ: [192.0.2.0/24]");
    dir.write("geosite.dat", [10, 10, 10, 2, 90, 90, 18, 4, 8, 7, 18, 0]);
    let mut geo = Geo::new(&dir.0, None, None);
    assert!(geo.ip("ZZ").is_err());
    assert!(geo.site("ZZ").is_err());
    Ok(())
}

#[test]
fn explicit_geo_paths_use_text_and_yaml_categories() -> Result<()> {
    let dir = Assets::new();
    dir.write(
        "countries.txt",
        "# sample\nZZ,192.0.2.0/24\nzz,2001:db8::/32\n",
    );
    dir.write(
        "sites.yml",
        "NEWS: [news.test, 'full:exact.test', 'keyword:search', 'regexp:^site[0-9]+\\.test$']\n",
    );
    let mut geo = Geo::new(&dir.0, Some("countries.txt"), Some("sites.yml"));
    let zz = geo.ip("zz")?;
    assert!(zz.matches(ip("192.0.2.45")));
    assert!(zz.matches(ip("2001:db8::e")));
    assert!(!zz.matches(ip("203.0.113.45")));
    let sites = geo.site("news")?;
    for host in ["a.news.test", "exact.test", "searching.test", "site23.test"] {
        assert!(sites.matches(host), "{host}");
    }
    assert!(!sites.matches("a.exact.test"));
    assert!(geo.site("unknown").is_err());
    Ok(())
}

fn field(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![tag * 8 + 2];
    prost::encode_length_delimiter(body.len(), &mut bytes).unwrap();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn v2ray_dat_supports_attribute_filters_and_reverse_cidrs() -> Result<()> {
    let dir = Assets::new();
    let cidr = [field(1, &[192, 0, 2, 0]), vec![16, 24]].concat();
    let group = [field(1, b"ZZ"), field(2, &cidr)].concat();
    let reverse = [field(1, b"OTHER"), field(2, &cidr), vec![24, 1]].concat();
    dir.write("GeoIP.dat", [field(1, &group), field(1, &reverse)].concat());
    let domain = |kind: u8, value: &[u8], attr: &[u8]| {
        field(
            2,
            &[vec![8, kind], field(2, value), field(3, &field(1, attr))].concat(),
        )
    };
    let group = [
        field(1, b"TEST"),
        domain(2, b"suffix.test", b"cn"),
        domain(3, b"exact.test", b"CN"),
        domain(0, b"search", b"ads"),
        domain(1, br"^site[0-9]+\.test$", b"ads"),
    ]
    .concat();
    dir.write("geosite.dat", field(1, &group));
    let mut geo = Geo::new(&dir.0, None, None);
    assert!(geo.ip("zz")?.matches(ip("192.0.2.1")));
    dir.write("GeoIP.dat", []);
    assert!(Geo::new(&dir.0, None, None).ip("zz").is_err());
    assert!(!geo.ip("other")?.matches(ip("192.0.2.1")));
    assert!(geo.ip("OTHER")?.matches(ip("198.51.100.1")));
    let cn = geo.site("test@CN")?;
    assert!(cn.matches("www.suffix.test"));
    assert!(cn.matches("exact.test"));
    assert!(!cn.matches("www.exact.test"));
    assert!(!cn.matches("search.test"));
    let ads = geo.site("test@!cn@ads")?;
    assert!(ads.matches("searching.test"));
    assert!(ads.matches("site10.test"));
    assert!(!ads.matches("exact.test"));
    assert!(geo.site("test@missing").is_err());
    Ok(())
}

#[test]
fn mihomo_generated_mrs_decodes_domain_trie_and_ip_ranges() -> Result<()> {
    let dir = Assets::new();
    let domains = STANDARD.decode("KLUv/QQAHQIANANNUlMBAAUBrIAAQGrrVVVVVYKqH3RzZXQuYWJkZXR1bGxjc2lwYS53bXgrLmFlKnhlLisFACDzmQSt8GMhjMy9AZLSRdA=")?;
    let ips = STANDARD.decode(
        "KLUv/QQAhQEAosIHD9ABAMhCAQDg40FE8uycB/9PwoREwsRRWWVJoy0ARgUANzcvk1OaM+AcBnNFcZeG6g==",
    )?;
    let list = |kind: &str| {
        provider(&format!(
            "type: http\nurl: http://127.0.0.1/fixture\nbehavior: {kind}\nformat: mrs"
        ))
    };
    let RuleSet::Domains(set) = list("domain").load(&dir.0, Some(&domains))? else {
        panic!()
    };
    for host in [
        "example.test",
        "www.example.test",
        "b.sub.test",
        "a.wild.test",
        "exact.test",
        "a.test",
    ] {
        assert!(set.matches(host), "{host}");
    }
    for host in ["sub.test", "b.a.wild.test", "sub.exact.test", "other.test"] {
        assert!(!set.matches(host), "{host}");
    }
    let RuleSet::Ips(set) = list("ipcidr").load(&dir.0, Some(&ips))? else {
        panic!()
    };
    assert!(set.matches(ip("192.0.2.1")));
    assert!(set.matches(ip("2001:db8::9")));
    assert!(!set.matches(ip("192.0.3.1")));
    assert!(list("domain").load(&dir.0, Some(&ips)).is_err());
    assert!(
        list("domain")
            .load(&dir.0, Some(&domains[..domains.len() - 1]))
            .is_err()
    );
    Ok(())
}

#[test]
fn synthetic_mmdb_uses_country_iso_code_and_rejects_truncation() -> Result<()> {
    let dir = Assets::new();
    let mut bytes = vec![0, 0, 1, 0, 0, 17];
    bytes.extend_from_slice(&[0; 16]);
    bytes.extend_from_slice(
        b"\xe1Gcountry\xe1Hiso_codeBZZ\xab\xcd\xefMaxMind.com\xe8\
        [binary_format_major_version\xa1\x02[binary_format_minor_version\xa0\
        Kbuild_epoch\x01\x02\x01Mdatabase_typePGeoLite2-Country\
        Kdescription\xe1BenDtestJip_version\xa1\x04Jnode_count\xc1\x01Krecord_size\xa1\x18",
    );
    dir.write("Country.mmdb", &bytes);
    let mut geo = Geo::new(&dir.0, None, None);
    assert!(geo.ip("zz")?.matches(ip("192.0.2.1")));
    assert!(!geo.ip("zz")?.matches(ip("127.0.0.1")));
    assert!(!geo.ip("yy")?.matches(ip("192.0.2.1")));
    dir.write("Country.mmdb", &bytes[..30]);
    assert!(Geo::new(&dir.0, None, None).ip("zz").is_err());
    Ok(())
}

#[test]
fn bundled_data_only_fills_absent_defaults() -> Result<()> {
    let dir = Assets::new();
    let bundle = Assets::new();
    let domain = [vec![8, 2], field(2, b"bundle.test")].concat();
    let group = [field(1, b"TEST"), field(2, &domain)].concat();
    bundle.write("geosite.dat", field(1, &group));
    let geo =
        |path: Option<&str>| Geo::new(&dir.0, None, path).with_fallback(Some(bundle.0.clone()));
    assert!(geo(None).site("test")?.matches("www.bundle.test"));
    assert!(geo(Some("missing.dat")).site("test").is_err());
    dir.write("geosite.yaml", "test: [local.test]");
    let local = geo(None).site("test")?;
    assert!(local.matches("local.test"));
    assert!(!local.matches("bundle.test"));
    dir.write("geosite.dat", [10, 255]);
    assert!(geo(None).site("test").is_err());
    Ok(())
}

#[test]
fn provider_caps_expanded_yaml_even_for_a_small_download() {
    let list = provider("type: http\nurl: http://127.0.0.1/test\nbehavior: classical");
    let expanded = format!(
        "payload: [&item '{}'{}]",
        "a".repeat(8192),
        ", *item".repeat(MAX_PROFILE / 8192)
    );
    assert!(
        list.load(Path::new("."), Some(expanded.as_bytes()))
            .is_err()
    );
}
