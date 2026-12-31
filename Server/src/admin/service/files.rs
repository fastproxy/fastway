use std::{
    fs::{self, DirBuilder, File, Metadata, Permissions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use nix::libc;
use rustls::pki_types::{CertificateDer, pem::PemObject};

use super::{CREDENTIALS, PROGRAM, Plan, UNIT};

pub(super) fn lock() -> Result<File> {
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open("/run/fastway-server-admin.lock")
        .context("Cannot open the gateway management lock.")?;
    let meta = lock.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == 0 && meta.nlink() == 1 && meta.mode() & 0o077 == 0,
        "Unsafe management lock."
    );
    lock.try_lock()
        .context("Another gateway operation is in progress.")?;
    Ok(lock)
}

pub(super) fn read_plan() -> Option<Plan> {
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(UNIT)
        .ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.uid() != 0 || meta.mode() & 0o022 != 0 || meta.len() > 65536 {
        return None;
    }
    let mut input = String::new();
    f.take(65537).read_to_string(&mut input).ok()?;
    Plan::from_unit(&input)
}

fn same(a: &Metadata, b: &Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn trusted_program(meta: &Metadata) -> bool {
    meta.is_file() && meta.uid() == 0 && meta.mode() & 0o6022 == 0 && meta.mode() & 0o001 != 0
}

pub(super) fn check_program() -> Result<()> {
    ensure!(
        fs::symlink_metadata(PROGRAM).is_ok_and(|m| trusted_program(&m)),
        "The installed binary is missing or has unsafe permissions."
    );
    Ok(())
}

pub(super) fn check_loaded_certificates() -> Result<()> {
    for name in ["server.crt", "client-ca.crt"] {
        let read = |directory: &str| -> Result<_> {
            Ok(CertificateDer::from_pem_reader(crate::credential(
                Path::new(directory),
                name,
            )?)?)
        };
        ensure!(
            read(CREDENTIALS)? == read("/run/fastway-server")?,
            "The active and installed certificates differ. Check the files before restarting."
        );
    }
    Ok(())
}

fn existing_program() -> Result<bool> {
    match fs::symlink_metadata(PROGRAM) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            ensure!(
                trusted_program(&meta) && same(&meta, &fs::metadata("/proc/self/exe")?),
                "The installation path already contains a different or unsafe program."
            );
            Ok(true)
        }
    }
}

pub(super) fn check_paths() -> Result<()> {
    for parent in ["/etc/systemd/system", "/usr/local/bin"] {
        ensure!(
            fs::symlink_metadata(parent)
                .is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0),
            "Missing or unsafe installation directory: {parent}."
        );
    }
    for path in [
        CREDENTIALS,
        UNIT,
        "/etc/systemd/system/fastway-server.service.d",
        "/etc/systemd/system/multi-user.target.wants/fastway-server.service",
    ] {
        ensure!(
            matches!(fs::symlink_metadata(path), Err(e) if e.kind()==std::io::ErrorKind::NotFound),
            "An installation path already exists. Inspect status before proceeding."
        );
    }
    existing_program()?;
    Ok(())
}

#[derive(Default)]
pub(super) struct Created(Vec<(PathBuf, Metadata)>);

impl Created {
    fn create(&mut self, path: &Path, mode: u32) -> Result<File> {
        let file = File::options()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)?;
        self.0.push((path.into(), file.metadata()?));
        file.set_permissions(Permissions::from_mode(mode))?;
        Ok(file)
    }

    fn publish(&mut self, path: &Path, mode: u32, mut input: impl Read) -> Result<()> {
        let temp = path.with_file_name(format!(".fastway-{:016x}", rand::random::<u64>()));
        let mut staging = Self::default();
        let mut file = staging.create(&temp, 0o600)?;
        std::io::copy(&mut input, &mut file)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        let meta = file.metadata()?;
        fs::hard_link(&temp, path)
            .context("Cannot publish a new gateway file without overwriting an existing path.")?;
        self.0.push((path.into(), meta));
        Ok(())
    }

    pub(super) fn install(source: &Path, plan: &Plan) -> Result<Self> {
        let mut created = Self::default();
        let dir = fs::symlink_metadata(source)
            .context("Cannot read the supplied credentials directory.")?;
        ensure!(
            dir.is_dir() && dir.mode() & 0o022 == 0,
            "Use a private credentials directory without symlinks."
        );
        DirBuilder::new()
            .mode(0o700)
            .create(CREDENTIALS)
            .context("Cannot create the server credentials directory.")?;
        created
            .0
            .push((CREDENTIALS.into(), fs::symlink_metadata(CREDENTIALS)?));
        for name in ["server.key", "server.crt", "client-ca.crt"] {
            let input = crate::owned_credential(source, name, dir.uid())
                .context("Check the supplied credentials and file permissions.")?;
            let mut output = created.create(&Path::new(CREDENTIALS).join(name), 0o400)?;
            let bytes = std::io::copy(&mut input.take(65537), &mut output)?;
            ensure!(bytes <= 65536, "Credential exceeds size limit.");
            output.sync_all()?;
        }
        crate::validate(Path::new(CREDENTIALS), crate::Mode::Primary)?;
        if !existing_program()? {
            created.publish(Path::new(PROGRAM), 0o755, File::open("/proc/self/exe")?)?;
        }
        created.publish(Path::new(UNIT), 0o644, plan.unit().as_bytes())?;
        Ok(created)
    }

    pub(super) fn commit(mut self) {
        self.0.clear();
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        for (path, old) in self.0.iter().rev() {
            if fs::symlink_metadata(path).is_ok_and(|current| same(&current, old)) {
                if old.is_dir() {
                    let _ = fs::remove_dir(path);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

pub(super) fn replace(expected: &Plan, next: &Plan) -> Result<()> {
    let temp = PathBuf::from(format!("{UNIT}.{:016x}", rand::random::<u64>()));
    let mut staging = Created::default();
    let mut file = staging.create(&temp, 0o644)?;
    file.write_all(next.unit().as_bytes())?;
    file.sync_all()?;
    ensure!(
        read_plan().as_ref() == Some(expected),
        "The service unit changed during this operation. Inspect it before retrying."
    );
    fs::rename(&temp, UNIT).context("Cannot replace the systemd unit.")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publish_keeps_existing_files_and_cleans_up_incomplete_writes() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("fastway-new-{:016x}", rand::random::<u64>()));
        DirBuilder::new().mode(0o700).create(&dir)?;
        let name = dir.join("program");
        let mut created = Created::default();
        assert!(created.publish(&name, 0o755, File::open(&dir)?).is_err());
        assert_eq!(fs::read_dir(&dir)?.count(), 0);
        created.publish(&name, 0o755, b"original".as_slice())?;
        assert!(
            created
                .publish(&name, 0o755, b"replacement".as_slice())
                .is_err()
        );
        assert_eq!(fs::read(&name)?, b"original");
        assert_eq!(fs::metadata(&name)?.mode() & 0o777, 0o755);
        drop(created);
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn rollback_preserves_an_independent_replacement() -> Result<()> {
        let file =
            std::env::temp_dir().join(format!("fastway-created-{:016x}", rand::random::<u64>()));
        let mut created = Created::default();
        let first = created.create(&file, 0o600)?;
        assert!(created.create(&file, 0o600).is_err());
        fs::remove_file(&file)?;
        fs::write(&file, b"operator")?;
        drop(created);
        assert_eq!(fs::read(&file)?, b"operator");
        drop(first);
        fs::remove_file(file)?;
        Ok(())
    }
}
