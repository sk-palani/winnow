//! The helper programs Winnow can use but does not need, and how to install them.
//!
//! Winnow never installs anything itself. It shows which helpers are missing and
//! the command for the user's distribution, to copy and run.

use std::path::{Path, PathBuf};

/// A program Winnow calls when it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tool {
    /// File name looked up on the path.
    pub program: &'static str,
    /// What the user knows it as.
    pub name: &'static str,
    /// What stops working without it.
    pub used_for: &'static str,
    /// Package names, in the order of [`PackageManager`] (Arch, Debian, Fedora, SUSE).
    packages: [&'static str; 4],
}

/// Helpers in the order they are listed.
pub const TOOLS: &[Tool] = &[
    Tool {
        program: "smartctl",
        name: "smartmontools",
        used_for: "Disk health checks",
        packages: ["smartmontools"; 4],
    },
    Tool {
        program: "udisksctl",
        name: "udisks2",
        used_for: "Mounting a shelved disk without asking for its folder",
        packages: ["udisks2"; 4],
    },
    Tool {
        program: "pkexec",
        name: "polkit",
        used_for: "Scanning folders only an administrator can read",
        packages: ["polkit", "pkexec", "polkit", "polkit"],
    },
    Tool {
        program: "fusermount3",
        name: "FUSE 3",
        used_for: "Unlocking encrypted folders (needed with the three below)",
        packages: ["fuse3"; 4],
    },
    Tool {
        program: "gocryptfs",
        name: "gocryptfs",
        used_for: "Unlocking gocryptfs folders",
        packages: ["gocryptfs"; 4],
    },
    Tool {
        program: "encfs",
        name: "EncFS",
        used_for: "Unlocking EncFS folders",
        packages: ["encfs"; 4],
    },
    Tool {
        program: "cryfs",
        name: "CryFS",
        used_for: "Unlocking CryFS folders",
        packages: ["cryfs"; 4],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageManager {
    Pacman,
    Apt,
    Dnf,
    Zypper,
}

impl PackageManager {
    fn index(self) -> usize {
        match self {
            Self::Pacman => 0,
            Self::Apt => 1,
            Self::Dnf => 2,
            Self::Zypper => 3,
        }
    }

    fn command(self) -> &'static str {
        match self {
            Self::Pacman => "sudo pacman -S",
            Self::Apt => "sudo apt install",
            Self::Dnf => "sudo dnf install",
            Self::Zypper => "sudo zypper install",
        }
    }
}

impl Tool {
    /// The package that provides this tool.
    pub fn package(&self, pm: PackageManager) -> &'static str {
        self.packages[pm.index()]
    }

    /// True if the program is on the path (or in the system's `sbin`, where
    /// some distributions keep `smartctl`).
    pub fn is_installed(&self) -> bool {
        find_program(self.program, std::env::var_os("PATH").as_deref()).is_some()
    }
}

fn find_program(program: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = path
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    dirs.extend(["/usr/sbin", "/sbin"].map(PathBuf::from));
    dirs.into_iter()
        .map(|d| d.join(program))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The package manager for the text of `/etc/os-release`, going by `ID` and
/// then the families in `ID_LIKE`. `None` for anything else.
pub fn package_manager_from(os_release: &str) -> Option<PackageManager> {
    let value = |key: &str| {
        os_release.lines().find_map(|l| {
            l.strip_prefix(key)
                .and_then(|r| r.strip_prefix('='))
                .map(|v| v.trim().trim_matches('"').to_string())
        })
    };
    let ids = value("ID").into_iter().chain(
        value("ID_LIKE")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>(),
    );
    ids.into_iter().find_map(|id| match id.as_str() {
        "arch" | "manjaro" | "endeavouros" | "cachyos" => Some(PackageManager::Pacman),
        "debian" | "ubuntu" | "linuxmint" | "pop" => Some(PackageManager::Apt),
        "fedora" | "rhel" | "centos" | "rocky" | "almalinux" => Some(PackageManager::Dnf),
        "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" | "suse" | "sles" => {
            Some(PackageManager::Zypper)
        }
        _ => None,
    })
}

/// The package manager of this machine.
pub fn detect_package_manager() -> Option<PackageManager> {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|t| package_manager_from(&t))
}

/// One command that installs all of `tools` (duplicates dropped).
pub fn install_command(tools: &[Tool], pm: PackageManager) -> String {
    let mut packages: Vec<&str> = Vec::new();
    for t in tools {
        let p = t.package(pm);
        if !packages.contains(&p) {
            packages.push(p);
        }
    }
    format!("{} {}", pm.command(), packages.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_are_found_by_id_then_id_like() {
        let os = |t: &str| package_manager_from(t);
        assert_eq!(
            os("ID=arch\nNAME=\"Arch Linux\""),
            Some(PackageManager::Pacman)
        );
        assert_eq!(
            os("ID=endeavouros\nID_LIKE=arch"),
            Some(PackageManager::Pacman)
        );
        assert_eq!(
            os("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian"),
            Some(PackageManager::Apt)
        );
        assert_eq!(os("ID=\"fedora\""), Some(PackageManager::Dnf));
        assert_eq!(
            os("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\""),
            Some(PackageManager::Zypper)
        );
        assert_eq!(
            os("ID=weird\nID_LIKE=\"rhel centos fedora\""),
            Some(PackageManager::Dnf),
            "falls back to the family"
        );
        assert_eq!(os("ID=nixos"), None);
        assert_eq!(os(""), None);
    }

    #[test]
    fn command_names_each_package_once() {
        let pick = |names: &[&str]| -> Vec<Tool> {
            TOOLS
                .iter()
                .filter(|t| names.contains(&t.program))
                .copied()
                .collect()
        };
        assert_eq!(
            install_command(&pick(&["smartctl", "pkexec"]), PackageManager::Pacman),
            "sudo pacman -S smartmontools polkit"
        );
        assert_eq!(
            install_command(&pick(&["pkexec"]), PackageManager::Apt),
            "sudo apt install pkexec"
        );
        assert_eq!(
            install_command(&pick(&["gocryptfs", "gocryptfs"]), PackageManager::Dnf),
            "sudo dnf install gocryptfs"
        );
    }

    #[test]
    fn program_lookup_uses_the_given_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("mytool");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = dir.path().join("notrunnable");
        std::fs::write(&plain, "x").unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(find_program("mytool", Some(&path)), Some(exe));
        assert_eq!(find_program("notrunnable", Some(&path)), None);
        assert_eq!(find_program("nothing-here-at-all", Some(&path)), None);
    }
}
