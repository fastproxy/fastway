use anyhow::{Result, ensure};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::PrivatePkcs8KeyDer;
use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

const KEY: &str = "client.pk8";

fn read_key(file: File) -> Result<PrivatePkcs8KeyDer<'static>> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.len() <= 4096
            && meta.mode() & 0o777 == 0o600
            && meta.uid() == unsafe { libc::geteuid() },
        "unsafe device key"
    );
    let mut bytes = Vec::new();
    file.take(4096).read_to_end(&mut bytes)?;
    Ok(bytes.into())
}

fn open(directory: &Path) -> std::io::Result<File> {
    File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(directory.join(KEY))
}

pub fn key(directory: &Path) -> Result<PrivatePkcs8KeyDer<'static>> {
    read_key(open(directory)?)
}

pub fn request(directory: &Path) -> Result<Vec<u8>> {
    let key = match open(directory) {
        Ok(file) => {
            KeyPair::from_pkcs8_der_and_sign_algo(&read_key(file)?, &PKCS_ECDSA_P256_SHA256)?
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
            let mut pending = tempfile::NamedTempFile::new_in(directory)?;
            pending.write_all(key.serialized_der())?;
            pending.as_file().sync_all()?;
            pending.persist_noclobber(directory.join(KEY))?;
            key
        }
        Err(error) => return Err(error.into()),
    };
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params
        .distinguished_name
        .push(DnType::CommonName, "fastway-client");
    Ok(params.serialize_request(&key)?.pem()?.into_bytes())
}
