use std::{
    fs::{self, DirBuilder, File},
    io::{Read, Write},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

use anyhow::{Context, Result, anyhow, ensure};
use nix::{libc, unistd::Uid};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PublicKeyData,
    SanType, SubjectPublicKeyInfo,
};
use time::{Duration, OffsetDateTime};
use x509_parser::{
    pem::parse_x509_pem,
    prelude::{FromDer, X509CertificationRequest, X509Version},
};
use zeroize::Zeroizing;

const MAX_CSR: u64 = 16 * 1024;

pub(super) fn request(out: &Path) -> Result<()> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let csr = subject("fastway-client").serialize_request(&key)?.pem()?;
    let private = Zeroizing::new(key.serialize_pem());
    save(out, &[], &[("client.key", &private), ("client.csr", &csr)])
}

fn client_key(path: &Path) -> Result<SubjectPublicKeyInfo> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.len() <= MAX_CSR, "Invalid CSR file");
    let mut bytes = Vec::new();
    file.take(MAX_CSR + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_CSR, "Oversized CSR");
    let bytes = bytes.trim_ascii();
    ensure!(
        bytes.starts_with(b"-----BEGIN CERTIFICATE REQUEST-----")
            && bytes.ends_with(b"-----END CERTIFICATE REQUEST-----"),
        "Expected a PEM certificate request"
    );
    let (rest, pem) = parse_x509_pem(bytes).map_err(|_| anyhow!("Invalid CSR encoding"))?;
    ensure!(rest.is_empty(), "Expected one CSR");
    let (rest, csr) =
        X509CertificationRequest::from_der(&pem.contents).map_err(|_| anyhow!("Invalid CSR"))?;
    let info = &csr.certification_request_info;
    ensure!(
        rest.is_empty() && info.version == X509Version::V1,
        "Invalid CSR"
    );
    let key = SubjectPublicKeyInfo::from_der(info.subject_pki.raw)?;
    ensure!(
        key.algorithm() == &PKCS_ECDSA_P256_SHA256,
        "Expected a P-256 key"
    );
    csr.verify_signature()?;
    Ok(key)
}

fn subject(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, name);
    params
}

fn sign(key: &impl PublicKeyData, ip: Option<Ipv4Addr>) -> Result<(String, String)> {
    let name = if ip.is_some() { "server" } else { "client" };
    let now = OffsetDateTime::now_utc();
    let mut ca = subject(&format!("Fastway {name} CA"));
    ca.not_before = now - Duration::minutes(5);
    ca.not_after = now + Duration::days(366);
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.key_usages.push(KeyUsagePurpose::KeyCertSign);
    let mut leaf = subject(&format!("fastway-{name}"));
    leaf.not_before = ca.not_before;
    leaf.not_after = now + Duration::days(365);
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.key_usages.push(KeyUsagePurpose::DigitalSignature);
    leaf.extended_key_usages.push(if let Some(ip) = ip {
        leaf.subject_alt_names.push(SanType::IpAddress(ip.into()));
        ExtendedKeyUsagePurpose::ServerAuth
    } else {
        ExtendedKeyUsagePurpose::ClientAuth
    });
    let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?)?;
    Ok((leaf.signed_by(key, &issuer)?.pem(), issuer.pem()))
}

pub(super) fn issue(ip: Ipv4Addr, client_csr: &Path, out: &Path) -> Result<()> {
    let client = client_key(client_csr)
        .map_err(|_| anyhow!("Expected a readable, signed P-256 client CSR in PEM format"))?;
    let (client_cert, client_ca) = sign(&client, None)?;
    let server = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let (server_cert, server_ca) = sign(&server, Some(ip))?;
    let private = Zeroizing::new(server.serialize_pem());
    save(
        out,
        &["server", "client"],
        &[
            ("server/server.key", &private),
            ("server/server.crt", &server_cert),
            ("server/client-ca.crt", &client_ca),
            ("client/client.crt", &client_cert),
            ("client/server-ca.crt", &server_ca),
        ],
    )
}

fn save(out: &Path, dirs: &[&str], files: &[(&str, &str)]) -> Result<()> {
    let absolute = std::path::absolute(out)?;
    let parent = absolute
        .parent()
        .context("Missing output parent")?
        .canonicalize()?;
    for ancestor in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(ancestor)?;
        ensure!(
            meta.is_dir()
                && (meta.uid() == 0 || meta.uid() == Uid::effective().as_raw())
                && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0),
            "Choose a trusted output directory"
        );
    }
    let out = parent.join(absolute.file_name().context("Invalid output directory")?);
    let mut directory = DirBuilder::new();
    directory.mode(0o700);
    directory
        .create(&out)
        .context("Choose a new output directory")?;
    let mut created_dirs = vec![out.clone()];
    let mut created_files = Vec::new();
    let result = (|| -> std::io::Result<()> {
        for dir in dirs {
            let path = out.join(dir);
            directory.create(&path)?;
            created_dirs.push(path);
        }
        for (name, data) in files {
            let path = out.join(name);
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            created_files.push(path);
            file.write_all(data.as_bytes())?;
            file.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        for path in created_files {
            let _ = fs::remove_file(path);
        }
        for path in created_dirs.into_iter().rev() {
            let _ = fs::remove_dir(path);
        }
    }
    result.context("Cannot write pairing files")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{
        ClientConfig, RootCertStore,
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject},
    };
    use std::{os::unix::fs::symlink, path::PathBuf, sync::Arc};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    fn scratch() -> PathBuf {
        std::env::temp_dir().join(format!("fastway-pairing-{:032x}", rand::random::<u128>()))
    }

    #[tokio::test]
    async fn issued_credentials_authenticate_with_the_original_client_key() -> Result<()> {
        let local = scratch();
        let out = scratch();
        request(&local)?;
        issue(Ipv4Addr::LOCALHOST, &local.join("client.csr"), &out)?;
        let server = out.join("server");
        let client = out.join("client");
        for dir in [&local, &out, &server, &client] {
            assert_eq!(dir.metadata()?.mode() & 0o777, 0o700);
            for entry in fs::read_dir(dir)? {
                let meta = entry?.metadata()?;
                if meta.is_file() {
                    assert_eq!(meta.mode() & 0o777, 0o600);
                }
            }
        }
        assert_eq!(fs::read_dir(&client)?.count(), 2);
        assert_eq!(fs::read_dir(&server)?.count(), 3);
        let acceptor = TlsAcceptor::from(Arc::new(crate::tls_config(crate::identity(&server)?)?));
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from_pem_file(client.join("server-ca.crt"))?)?;
        let config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(roots)
                .with_client_auth_cert(
                    vec![CertificateDer::from_pem_file(client.join("client.crt"))?],
                    PrivatePkcs8KeyDer::from_pem_file(local.join("client.key"))?.into(),
                )?;
        let connector = TlsConnector::from(Arc::new(config));
        for ip in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 0, 2, 3)] {
            let (a, b) = tokio::io::duplex(8192);
            let result = tokio::try_join!(connector.connect(ip.into(), a), acceptor.accept(b));
            if ip == Ipv4Addr::LOCALHOST {
                result?;
            } else {
                assert!(result.is_err());
            }
        }
        fs::remove_dir_all(local)?;
        fs::remove_dir_all(out)?;
        Ok(())
    }

    #[test]
    fn ignores_requested_subject_names_and_privileges() -> Result<()> {
        let local = scratch();
        let out = scratch();
        let mut params = CertificateParams::new(vec!["untrusted.example".to_owned()])?;
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages.push(KeyUsagePurpose::KeyCertSign);
        params
            .extended_key_usages
            .push(ExtendedKeyUsagePurpose::ServerAuth);
        let csr = params
            .serialize_request(&KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?)?
            .pem()?;
        File::create_new(&local)?.write_all(csr.as_bytes())?;
        issue(Ipv4Addr::LOCALHOST, &local, &out)?;
        let der = CertificateDer::from_pem_file(out.join("client/client.crt"))?;
        let (_, cert) = x509_parser::parse_x509_certificate(&der).unwrap();
        assert_eq!(cert.subject().to_string(), "CN=fastway-client");
        assert!(cert.subject_alternative_name()?.is_none());
        assert!(!cert.is_ca());
        let usage = cert.key_usage()?.unwrap().value;
        assert!(usage.digital_signature() && !usage.key_cert_sign());
        let eku = cert.extended_key_usage()?.unwrap().value;
        assert!(eku.client_auth && !eku.server_auth && !eku.any);
        fs::remove_file(local)?;
        fs::remove_dir_all(out)?;
        Ok(())
    }

    #[test]
    fn rejects_invalid_requests_and_preserves_existing_paths() -> Result<()> {
        let local = scratch();
        request(&local)?;
        let csr = local.join("client.csr");
        let original = fs::read(&csr)?;
        assert!(request(&local).is_err());
        assert!(issue(Ipv4Addr::LOCALHOST, &csr, &local).is_err());
        assert_eq!(fs::read(&csr)?, original);
        let alias = local.join("alias");
        symlink(&csr, &alias)?;
        let out = local.join("issued");
        assert!(request(&alias).is_err());
        assert!(issue(Ipv4Addr::LOCALHOST, &alias, &out).is_err());
        assert!(alias.is_symlink());
        let other = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384)?;
        let p384 = CertificateParams::default()
            .serialize_request(&other)?
            .pem()?;
        let mut oversized = original.clone();
        oversized.resize(MAX_CSR as usize + 1, b' ');
        let mut changed = original;
        let index = changed
            .windows(b"-----END".len())
            .position(|w| w == b"-----END")
            .unwrap()
            - 8;
        changed[index] = if changed[index] == b'A' { b'B' } else { b'A' };
        for invalid in [changed, p384.into_bytes(), oversized] {
            fs::write(&csr, invalid)?;
            assert!(issue(Ipv4Addr::LOCALHOST, &csr, &out).is_err());
            assert!(!out.exists());
        }
        fs::remove_dir_all(local)?;
        Ok(())
    }
}
