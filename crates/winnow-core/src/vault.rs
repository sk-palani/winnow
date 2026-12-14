//! Unlock and lock encrypted folders (EncFS, gocryptfs, CryFS) with the tools the
//! user already has installed. Winnow never reads the encrypted contents itself.
//!
//! The password goes to the tool on its standard input, never on a command line,
//! in the environment or in a log. It is not kept after the call.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("{0} can't be unlocked by Winnow yet")]
    Unsupported(String),
    #[error("{0} is not installed. Install it to unlock this folder")]
    NotInstalled(&'static str),
    #[error("could not unlock: {0}")]
    Failed(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("no runtime directory to mount into")]
    NoRuntimeDir,
}

/// The encryption tools Winnow can drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultKind {
    EncFs,
    GoCryptFs,
    CryFs,
}

impl VaultKind {
    /// From the tool name recorded by the scan ("EncFS", "gocryptfs", "CryFS").
    pub fn from_tool(tool: &str) -> Option<Self> {
        match tool {
            "EncFS" => Some(Self::EncFs),
            "gocryptfs" => Some(Self::GoCryptFs),
            "CryFS" => Some(Self::CryFs),
            _ => None,
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::EncFs => "encfs",
            Self::GoCryptFs => "gocryptfs",
            Self::CryFs => "cryfs",
        }
    }

    /// Arguments that read the password from standard input and detach once mounted.
    fn args(self, cipher: &Path, mount: &Path) -> Vec<std::ffi::OsString> {
        let mut a: Vec<std::ffi::OsString> = Vec::new();
        match self {
            Self::EncFs => a.push("--stdinpass".into()),
            Self::GoCryptFs => a.push("-q".into()),
            Self::CryFs => {}
        }
        a.push(cipher.into());
        a.push(mount.into());
        a
    }
}

/// Where a vault is mounted while unlocked: under the user's runtime directory, which
/// is private to them and cleared at logout.
pub fn mount_dir_for(fs_uuid: &str, rel_path: &str) -> Result<PathBuf, VaultError> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or(VaultError::NoRuntimeDir)?;
    let slug: String = rel_path
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let uuid: String = fs_uuid
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    Ok(runtime.join("winnow-vaults").join(format!("{uuid}-{slug}")))
}

/// True when something is mounted at `dir` (its device differs from its parent's).
pub fn is_unlocked(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(m), Some(parent)) = (std::fs::metadata(dir), dir.parent()) else {
        return false;
    };
    std::fs::metadata(parent).is_ok_and(|p| p.dev() != m.dev())
}

/// Unlock `cipher_dir` at `mount_dir` with the installed tool.
pub fn unlock(
    kind: VaultKind,
    cipher_dir: &Path,
    mount_dir: &Path,
    password: &str,
) -> Result<(), VaultError> {
    unlock_with(
        Path::new(kind.program()),
        kind,
        cipher_dir,
        mount_dir,
        password,
    )
}

fn unlock_with(
    program: &Path,
    kind: VaultKind,
    cipher_dir: &Path,
    mount_dir: &Path,
    password: &str,
) -> Result<(), VaultError> {
    if is_unlocked(mount_dir) {
        return Ok(());
    }
    create_private_dir(mount_dir)?;
    let mut cmd = Command::new(program);
    cmd.args(kind.args(cipher_dir, mount_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if kind == VaultKind::CryFs {
        cmd.env("CRYFS_FRONTEND", "noninteractive");
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(VaultError::NotInstalled(kind.program()));
        }
        Err(e) => return Err(e.into()),
    };
    if let Some(mut stdin) = child.stdin.take() {
        // A tool that fails early may close the pipe first: that is not an error here,
        // its exit status says what happened.
        let _ = writeln!(stdin, "{password}");
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("wrong password or damaged folder")
        .trim();
    // The tools never echo the password, but cap what we pass on anyway.
    Err(VaultError::Failed(line.chars().take(200).collect()))
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Lock a vault: unmount it. Fails (and changes nothing) if something is using it.
pub fn lock(mount_dir: &Path) -> Result<(), VaultError> {
    if !is_unlocked(mount_dir) {
        return Ok(());
    }
    for program in ["fusermount3", "fusermount"] {
        match Command::new(program).arg("-u").arg(mount_dir).output() {
            Ok(out) if out.status.success() => {
                // Empty mount points are ours to tidy up; a failure here is harmless.
                let _ = std::fs::remove_dir(mount_dir);
                return Ok(());
            }
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(VaultError::Failed(text.chars().take(200).collect()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(VaultError::NotInstalled("fusermount3"))
}

/// Unlocked vaults that Winnow mounted from a disk, found by the disk's filesystem UUID.
pub fn unlocked_for_disk(fs_uuid: &str) -> Vec<PathBuf> {
    let Ok(base) = mount_dir_for(fs_uuid, "") else {
        return Vec::new();
    };
    let (Some(parent), Some(prefix)) = (base.parent(), base.file_name().and_then(|n| n.to_str()))
    else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix))
                && is_unlocked(p)
        })
        .collect()
}

/// Lock every vault from this disk. Stops at the first that is busy.
pub fn lock_all_for_disk(fs_uuid: &str) -> Result<usize, VaultError> {
    let dirs = unlocked_for_disk(fs_uuid);
    for dir in &dirs {
        lock(dir)?;
    }
    Ok(dirs.len())
}

/// Swap areas that live on a drive, from `/proc/swaps` text. `drive` is the whole
/// device, e.g. `/dev/sda`; partitions are `/dev/sda1`, `/dev/nvme0n1p2` and so on.
pub fn swap_on_drive(proc_swaps: &str, drive: &str) -> Vec<String> {
    proc_swaps
        .lines()
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .filter(|dev| {
            dev.strip_prefix(drive).is_some_and(|rest| {
                let digits = rest.strip_prefix('p').unwrap_or(rest);
                !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
            })
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    fn fake_tool(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("fake-tool");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn tool_names_map_to_kinds() {
        assert_eq!(VaultKind::from_tool("EncFS"), Some(VaultKind::EncFs));
        assert_eq!(
            VaultKind::from_tool("gocryptfs"),
            Some(VaultKind::GoCryptFs)
        );
        assert_eq!(VaultKind::from_tool("CryFS"), Some(VaultKind::CryFs));
        assert_eq!(VaultKind::from_tool("Cryptomator"), None);
    }

    #[test]
    fn password_goes_to_stdin_only() {
        let d = tempdir().unwrap();
        let seen = d.path().join("seen");
        // Records its arguments and what it read on stdin; accepts only "s3cret".
        let tool = fake_tool(
            d.path(),
            &format!(
                "echo \"$@\" > {0}.args; read pw; echo \"$pw\" > {0}.stdin; [ \"$pw\" = s3cret ] || {{ echo 'Error decoding volume key, password incorrect' >&2; exit 1; }}",
                seen.display()
            ),
        );
        let (cipher, mount) = (d.path().join("c"), d.path().join("m"));
        let err = unlock_with(&tool, VaultKind::EncFs, &cipher, &mount, "wrong").unwrap_err();
        assert!(matches!(&err, VaultError::Failed(m) if m.contains("password incorrect")));
        unlock_with(&tool, VaultKind::EncFs, &cipher, &mount, "s3cret").unwrap();

        let args = std::fs::read_to_string(format!("{}.args", seen.display())).unwrap();
        assert!(
            args.contains("--stdinpass") && !args.contains("s3cret"),
            "{args}"
        );
        let stdin = std::fs::read_to_string(format!("{}.stdin", seen.display())).unwrap();
        assert_eq!(stdin.trim(), "s3cret");
        // The mount point was created private.
        let mode = std::fs::metadata(&mount).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn missing_tool_is_reported() {
        let d = tempdir().unwrap();
        let err = unlock_with(
            &d.path().join("no-such-tool"),
            VaultKind::GoCryptFs,
            d.path(),
            &d.path().join("m"),
            "x",
        )
        .unwrap_err();
        assert!(matches!(err, VaultError::NotInstalled("gocryptfs")));
    }

    #[test]
    fn swap_partitions_are_matched_to_their_drive() {
        let swaps = "Filename\tType\tSize\tUsed\tPriority\n/dev/sda1 partition 2097148 0 -2\n/dev/zram0 partition 8 0 100\n/dev/sdaa1 partition 8 0 1\n";
        assert_eq!(swap_on_drive(swaps, "/dev/sda"), ["/dev/sda1"]);
        assert!(swap_on_drive(swaps, "/dev/sdb").is_empty());
    }

    #[test]
    fn plain_folder_is_not_unlocked() {
        let d = tempdir().unwrap();
        std::fs::create_dir(d.path().join("m")).unwrap();
        assert!(!is_unlocked(&d.path().join("m")));
        assert!(lock(&d.path().join("m")).is_ok());
    }
}
