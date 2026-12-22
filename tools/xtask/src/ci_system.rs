//! Live System service-limit probe. No package build or helper access.

use crate::{Result, run};
use std::{fs, path::Path, process::Command};

pub(super) fn service_limits(bus: &Path, evidence: &Path) -> Result {
    if !bus.is_absolute() {
        return Err("select an absolute systemd user bus path".into());
    }
    let evidence = std::path::absolute(evidence)?;
    fs::create_dir_all(
        evidence
            .parent()
            .ok_or("missing evidence parent")?,
    )?;
    let status = Command::new("cargo")
        .args([
            "run",
            "--locked",
            "-p",
            "syrox-engine",
            "--example",
            "system_service_limits",
            "--",
        ])
        .arg(bus)
        .arg(&evidence)
        .status()?;
    if !status.success() {
        return Err("live System service limit verification failed".into());
    }
    Ok(())
}

/// Only an explicitly selected hosted, disposable CI job may start a user
/// manager. Local invocations must supply the address of an existing manager.
pub(super) fn hosted_service_limits(evidence: &Path) -> Result {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("--github-hosted requires a disposable GitHub-hosted runner".into());
    }
    let output = Command::new("id").arg("-u").output()?;
    let uid: u32 = std::str::from_utf8(&output.stdout)?
        .trim_end()
        .parse()?;
    if !output.status.success() || uid == 0 {
        return Err("the CI probe requires a non-root builder uid".into());
    }
    run(
        "sudo",
        &[
            "-n",
            "systemctl",
            "start",
            &format!("user@{uid}.service"),
        ],
    )?;
    service_limits(
        Path::new(&format!("/run/user/{uid}/bus")),
        evidence,
    )
}
