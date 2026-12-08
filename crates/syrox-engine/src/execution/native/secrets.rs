use super::mount;
use crate::execution::configuration::{MountKind, WorkerMount, valid_secret_target};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
use std::os::fd::AsFd as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

const DIRECTORY: &str = "syrox/secrets";
const FLAGS: libc::c_ulong = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;

pub(super) fn mount_secrets(root: &Path, bindings: &[WorkerMount]) -> io::Result<()> {
    let mut secrets = bindings
        .iter()
        .filter(|binding| binding.kind == MountKind::Secret)
        .peekable();
    if secrets.peek().is_none() {
        return Ok(());
    }

    // The anonymous shmem mount backing a memfd cannot be bind-mounted into
    // this mount namespace. Keep seals on the transport descriptors; copy only
    // the admitted files onto a separate, private tmpfs before payload exec.
    let directory = root.join(DIRECTORY);
    fs::create_dir_all(&directory)?;
    mount(
        Some(Path::new("tmpfs")),
        &directory,
        Some(c"tmpfs"),
        FLAGS,
    )?;
    for binding in secrets {
        if !valid_secret_target(&binding.target) {
            return Err(io::Error::other("invalid secret target"));
        }
        let relative = binding
            .target
            .strip_prefix(Path::new("/").join(DIRECTORY))
            .map_err(io::Error::other)?;
        install(&binding.source, &directory.join(relative))?;
    }
    mount(
        None,
        &directory,
        None,
        libc::MS_REMOUNT | libc::MS_RDONLY | FLAGS,
    )
}

fn install(source: &Path, destination: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    crate::platform::linux::fd::sealed_file::validate(input.as_fd())?;
    let length = input.metadata()?.len();
    fs::create_dir_all(
        destination
            .parent()
            .ok_or_else(|| io::Error::other("invalid secret target"))?,
    )?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o400)
        .open(destination)?;
    if io::copy(&mut input, &mut output)? != length {
        return Err(io::Error::other("incomplete secret snapshot"));
    }
    output.set_permissions(Permissions::from_mode(0o400))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd as _;

    #[test]
    fn installs_only_sealed_snapshots_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let plain = directory.path().join("plain");
        let target = directory.path().join("service/token");
        let bytes = b"synthetic\0credential\xff";
        fs::write(&plain, bytes).unwrap();
        assert!(install(&plain, &target).is_err());
        assert!(!target.exists());

        let snapshot = syrox_system::descriptor::sealed::snapshot_bytes(bytes, || Ok(())).unwrap();
        let source = format!("/proc/self/fd/{}", snapshot.as_raw_fd());
        install(Path::new(&source), &target).unwrap();
        assert!(install(Path::new(&source), &target).is_err());
        assert_eq!(
            fs::metadata(&target)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400
        );
        assert_eq!(fs::read(target).unwrap(), bytes);
    }
}
