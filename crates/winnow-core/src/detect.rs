//! Auto-detection of disks you can add to the catalog.
//!
//! Lists every filesystem the system knows about (mounted or not), so the UI
//! can offer "Photos · 2 TB · USB" instead of asking for a folder. Detection
//! uses `lsblk`; mounting uses `udisksctl`, which the desktop already allows
//! for removable drives without a password.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::{classify_drive, drive_model, DiskIdentity};

/// One filesystem found on a block device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedFs {
    /// Device node of the partition, e.g. `/dev/sdb1`.
    pub device: String,
    /// Filesystem UUID/label/type from the partition; serial, model and size
    /// from the whole drive behind it.
    pub identity: DiskIdentity,
    /// Size of the filesystem's partition in bytes.
    pub partition_bytes: Option<u64>,
    /// Where it is mounted now, if it is.
    pub mountpoint: Option<PathBuf>,
    /// Capacity and bytes used as the mounted filesystem reports them (smaller
    /// than the partition: formatting overhead is already taken off). `None`
    /// while it is not mounted.
    #[serde(default)]
    pub capacity_bytes: Option<u64>,
    #[serde(default)]
    pub used_bytes: Option<u64>,
    /// Hot-pluggable, removable or on USB.
    pub external: bool,
    /// Bus the drive is on (`usb`, `sata`, `nvme`, …).
    pub transport: Option<String>,
}

impl DetectedFs {
    /// A short name for lists: the filesystem label, else the device node.
    pub fn display_name(&self) -> String {
        self.identity
            .fs_label
            .clone()
            .unwrap_or_else(|| self.device.clone())
    }
}

/// Filesystems that are not data volumes, but containers or system plumbing.
const NOT_DATA: &[&str] = &[
    "swap",
    "crypto_LUKS",
    "LVM2_member",
    "linux_raid_member",
    "isw_raid_member",
    "ddf_raid_member",
    "zfs_member",
    "bcache",
    "squashfs",
];

/// Mount points that belong to the running system, never a disk to catalog.
const SYSTEM_MOUNTS: &[&str] = &["/", "/boot", "/efi", "/usr", "/var", "/nix", "/home"];

/// List data filesystems on this machine, external drives first. The running
/// system's own volumes (`/`, `/boot`, `/home`, swap) are left out.
/// Returns an empty list if `lsblk` is missing or fails.
pub fn list_filesystems() -> Vec<DetectedFs> {
    if in_flatpak() {
        // `lsblk` cannot read file system details in the sandbox; the app
        // hands over what the desktop's volume service reports instead.
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        return sandbox_filesystems(&mountinfo, sandbox_volumes());
    }
    let Ok(out) = Command::new("lsblk")
        .args([
            "-J",
            "-l",
            "-b",
            "-o",
            "NAME,PATH,TYPE,UUID,LABEL,FSTYPE,SERIAL,VENDOR,MODEL,WWN,SIZE,PKNAME,MOUNTPOINTS,RM,HOTPLUG,TRAN,ROTA",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_filesystems(&out.stdout)
}

fn parse_filesystems(json: &[u8]) -> Vec<DetectedFs> {
    let Ok(v) = serde_json::from_slice::<Value>(json) else {
        return Vec::new();
    };
    let Some(devices) = v.get("blockdevices").and_then(Value::as_array) else {
        return Vec::new();
    };
    let text = |d: &Value, k: &str| -> Option<String> {
        d.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    // lsblk prints booleans as true/false, older versions as "0"/"1".
    let flag = |d: &Value, k: &str| match d.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "1",
        Some(Value::Number(n)) => n.as_u64() == Some(1),
        _ => false,
    };
    let size = |d: &Value| {
        d.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
    };

    let mut out = Vec::new();
    for node in devices {
        let kind = text(node, "type").unwrap_or_default();
        let name = text(node, "name").unwrap_or_default();
        if matches!(kind.as_str(), "loop" | "rom") || name.starts_with("zram") {
            continue;
        }
        let Some(fstype) = text(node, "fstype") else {
            continue;
        };
        if NOT_DATA.contains(&fstype.as_str()) {
            continue;
        }
        let mountpoints: Vec<String> = node
            .get("mountpoints")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|m| *m != "[SWAP]")
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if mountpoints
            .iter()
            .any(|m| SYSTEM_MOUNTS.contains(&m.as_str()) || m.starts_with("/boot"))
        {
            continue;
        }

        // Walk up to the physical drive (partition → disk; LUKS/LVM add levels).
        let mut drive = node;
        for _ in 0..8 {
            let Some(parent) = text(drive, "pkname") else {
                break;
            };
            match devices
                .iter()
                .find(|d| text(d, "name").as_deref() == Some(parent.as_str()))
            {
                Some(p) => drive = p,
                None => break,
            }
        }

        let transport = text(drive, "tran");
        let external = flag(drive, "hotplug")
            || flag(drive, "rm")
            || flag(node, "hotplug")
            || transport.as_deref() == Some("usb");
        let (media, tech) = classify_drive(drive, external);
        let usage = mountpoints
            .first()
            .and_then(|m| crate::catalog_scan::fs_usage(std::path::Path::new(m)));
        out.push(DetectedFs {
            device: text(node, "path").unwrap_or_else(|| format!("/dev/{name}")),
            identity: DiskIdentity {
                fs_uuid: text(node, "uuid"),
                fs_label: text(node, "label"),
                fs_type: Some(fstype),
                drive_serial: text(drive, "serial"),
                wwn: text(drive, "wwn"),
                model: drive_model(text(drive, "vendor"), text(drive, "model")),
                size_bytes: size(drive),
                external: Some(external),
                media: Some(media),
                tech,
            },
            partition_bytes: size(node),
            mountpoint: mountpoints.first().map(PathBuf::from),
            capacity_bytes: usage.map(|u| u.0),
            used_bytes: usage.map(|u| u.1),
            external,
            transport,
        });
    }
    out.sort_by(|a, b| {
        b.external
            .cmp(&a.external)
            .then_with(|| a.display_name().cmp(&b.display_name()))
    });
    out
}

/// Whether the app runs inside a Flatpak sandbox. There, host tools such as
/// `udisksctl`, `smartctl` and `pkexec` are not available, and raw drives cannot
/// be opened, so the features that need them are switched off or use GIO instead.
pub fn in_flatpak() -> bool {
    in_flatpak_at(Path::new("/.flatpak-info"))
}

fn in_flatpak_at(marker: &Path) -> bool {
    marker.exists()
}

/// Disks as the desktop's volume service (GIO) reports them. Inside the Flatpak
/// sandbox `lsblk` cannot read UUIDs, labels or file system types, so the
/// interface fills this in (see `set_sandbox_volumes`) and the lookups below
/// read it. It stays empty outside the sandbox.
static SANDBOX_VOLUMES: Mutex<Vec<DetectedFs>> = Mutex::new(Vec::new());

/// Replace the sandbox's disk list. Disks of the running system are dropped,
/// as the `lsblk` path does.
pub fn set_sandbox_volumes(mut volumes: Vec<DetectedFs>) {
    volumes.retain(|v| {
        !v.mountpoint.as_ref().is_some_and(|m| {
            SYSTEM_MOUNTS.iter().any(|s| m == Path::new(s)) || m.starts_with("/boot")
        })
    });
    *SANDBOX_VOLUMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = volumes;
}

fn sandbox_volumes() -> Vec<DetectedFs> {
    SANDBOX_VOLUMES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Complete a sandbox disk list with what only the file system itself can
/// tell: capacity and use, and the type from the mount table.
fn sandbox_filesystems(mountinfo: &str, mut volumes: Vec<DetectedFs>) -> Vec<DetectedFs> {
    for v in &mut volumes {
        let Some(mount) = v.mountpoint.clone() else {
            continue;
        };
        if let Some((cap, used, _free)) = crate::catalog_scan::fs_usage(&mount) {
            v.capacity_bytes = Some(cap);
            v.used_bytes = Some(used);
            v.partition_bytes = v.partition_bytes.or(Some(cap));
            v.identity.size_bytes = v.identity.size_bytes.or(Some(cap));
        }
        if v.identity.fs_type.is_none() {
            v.identity.fs_type = mount_fs_type(mountinfo, &mount);
        }
    }
    volumes.sort_by(|a, b| {
        b.external
            .cmp(&a.external)
            .then_with(|| a.display_name().cmp(&b.display_name()))
    });
    volumes
}

/// File system type of the mount at `mount`, from `/proc/self/mountinfo` text.
fn mount_fs_type(mountinfo: &str, mount: &Path) -> Option<String> {
    mountinfo.lines().find_map(|line| {
        let (head, tail) = line.split_once(" - ")?;
        let point = head.split(' ').nth(4)?;
        (Path::new(&unescape_mount(point)) == mount)
            .then(|| tail.split(' ').next().map(str::to_string))
            .flatten()
    })
}

/// The mount table writes spaces and a few other bytes as octal escapes.
fn unescape_mount(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Identity of the disk that holds `path`, from the sandbox disk list: the
/// disk with the deepest mount point above it.
pub(crate) fn sandbox_identity(path: &Path) -> Option<DiskIdentity> {
    identity_for_path(&sandbox_volumes(), path)
}

fn identity_for_path(volumes: &[DetectedFs], path: &Path) -> Option<DiskIdentity> {
    volumes
        .iter()
        .filter_map(|v| {
            let m = v.mountpoint.as_ref()?;
            path.starts_with(m).then(|| (m.components().count(), v))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, v)| {
            let mut id = v.identity.clone();
            id.external = Some(v.external);
            id
        })
}

/// Where the disk with this UUID is mounted, from the sandbox disk list.
pub(crate) fn sandbox_mount(fs_uuid: &str) -> Option<PathBuf> {
    sandbox_volumes()
        .into_iter()
        .find(|v| v.identity.fs_uuid.as_deref() == Some(fs_uuid))
        .and_then(|v| v.mountpoint)
}

/// Mount a detected filesystem through udisks (no password for removable
/// drives) and return where it landed. Already-mounted is success.
pub fn mount_device(device: &str) -> Result<PathBuf, String> {
    let out = Command::new("udisksctl")
        .args(["mount", "--no-user-interaction", "-b", device])
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "udisksctl is not installed (package: udisks2)".to_string()
            } else {
                e.to_string()
            }
        })?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_udisks_mount(&stdout, &stderr).ok_or_else(|| {
        let msg = stderr.trim();
        if msg.is_empty() {
            "could not mount the disk".to_string()
        } else {
            msg.to_string()
        }
    })
}

fn parse_udisks_mount(stdout: &str, stderr: &str) -> Option<PathBuf> {
    // Success: "Mounted /dev/sdb1 at /run/media/me/Photos."
    if let Some(rest) = stdout.trim().strip_prefix("Mounted ") {
        let at = rest.split(" at ").nth(1)?;
        return Some(PathBuf::from(at.trim().trim_end_matches('.')));
    }
    // Already mounted: "... is already mounted at `/run/media/me/Photos'."
    let (_, rest) = stderr.split_once("already mounted at `")?;
    let (path, _) = rest.split_once('\'')?;
    Some(PathBuf::from(path))
}

/// What to do to get at a catalogued disk's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountPlan {
    /// It is mounted here already.
    Use(PathBuf),
    /// It is plugged in but not mounted: mount this device.
    Mount(String),
    /// Its filesystem is known, and it is not plugged in. Asking for a folder
    /// would be pointless: the user needs to plug it in.
    NotPlugged,
    /// Nothing identifies it (no filesystem UUID): let the user point at the folder.
    Ask,
}

/// Decide how to reach a disk. `known` is a mount point already known;
/// `found` is what `list_filesystems` reports now.
pub fn plan_mount(
    known: Option<PathBuf>,
    fs_uuid: Option<&str>,
    found: &[DetectedFs],
) -> MountPlan {
    if let Some(path) = known {
        return MountPlan::Use(path);
    }
    let Some(uuid) = fs_uuid else {
        return MountPlan::Ask;
    };
    match found
        .iter()
        .find(|d| d.identity.fs_uuid.as_deref() == Some(uuid))
    {
        Some(fs) => match &fs.mountpoint {
            Some(m) => MountPlan::Use(m.clone()),
            None => MountPlan::Mount(fs.device.clone()),
        },
        None => MountPlan::NotPlugged,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::MediaKind;

    const LSBLK: &str = r#"{"blockdevices":[
      {"name":"sda","path":"/dev/sda","type":"disk","uuid":null,"label":null,"fstype":null,
       "serial":"NAD31X9Z","model":"FireCuda HDD","wwn":null,"size":2000398933504,"pkname":null,
       "mountpoints":[null],"rm":false,"hotplug":true,"tran":"usb"},
      {"name":"sda1","path":"/dev/sda1","type":"part","uuid":"U-1","label":"Media","fstype":"ext4",
       "serial":null,"model":null,"wwn":null,"size":998579896320,"pkname":"sda",
       "mountpoints":[null],"rm":false,"hotplug":true,"tran":null},
      {"name":"sda2","path":"/dev/sda2","type":"part","uuid":"U-2","label":"Storage","fstype":"ext4",
       "serial":null,"model":null,"wwn":null,"size":998579896320,"pkname":"sda",
       "mountpoints":["/run/media/me/Storage"],"rm":"0","hotplug":"1","tran":null},
      {"name":"nvme0n1","path":"/dev/nvme0n1","type":"disk","uuid":null,"label":null,"fstype":null,
       "serial":"S1","model":"Samsung","wwn":null,"size":500107862016,"pkname":null,
       "mountpoints":[null],"rm":false,"hotplug":false,"tran":"nvme"},
      {"name":"nvme0n1p1","path":"/dev/nvme0n1p1","type":"part","uuid":"E","label":null,"fstype":"vfat",
       "serial":null,"model":null,"wwn":null,"size":1,"pkname":"nvme0n1",
       "mountpoints":["/boot/efi"],"rm":false,"hotplug":false,"tran":null},
      {"name":"nvme0n1p2","path":"/dev/nvme0n1p2","type":"part","uuid":"L","label":null,"fstype":"crypto_LUKS",
       "serial":null,"model":null,"wwn":null,"size":1,"pkname":"nvme0n1",
       "mountpoints":[null],"rm":false,"hotplug":false,"tran":null},
      {"name":"home","path":"/dev/mapper/home","type":"crypt","uuid":"H","label":null,"fstype":"ext4",
       "serial":null,"model":null,"wwn":null,"size":1,"pkname":"nvme0n1p2",
       "mountpoints":["/home"],"rm":false,"hotplug":false,"tran":null},
      {"name":"sdc1","path":"/dev/sdc1","type":"part","uuid":"U-3","label":"Archive","fstype":"ntfs",
       "serial":null,"model":null,"wwn":null,"size":5,"pkname":"sdc",
       "mountpoints":[null],"rm":false,"hotplug":false,"tran":null},
      {"name":"sdc","path":"/dev/sdc","type":"disk","uuid":null,"label":null,"fstype":null,
       "serial":"SATA1","model":"WD Blue","wwn":null,"size":9,"pkname":null,
       "mountpoints":[null],"rm":false,"hotplug":false,"tran":"sata"},
      {"name":"zram0","path":"/dev/zram0","type":"disk","fstype":"swap","mountpoints":["[SWAP]"]},
      {"name":"loop0","path":"/dev/loop0","type":"loop","fstype":"squashfs","mountpoints":["/snap/x"]}]}"#;

    #[test]
    fn finds_external_and_internal_data_disks_only() {
        let found = parse_filesystems(LSBLK.as_bytes());
        let names: Vec<_> = found.iter().map(|f| f.device.as_str()).collect();
        // External first (by label), then the internal SATA disk. No system
        // volumes, LUKS container, swap or loop devices.
        assert_eq!(names, ["/dev/sda1", "/dev/sda2", "/dev/sdc1"]);
    }

    #[test]
    fn partition_gets_identity_from_label_and_drive() {
        let found = parse_filesystems(LSBLK.as_bytes());
        let media = &found[0];
        assert_eq!(media.display_name(), "Media");
        assert_eq!(media.identity.fs_uuid.as_deref(), Some("U-1"));
        assert_eq!(media.identity.drive_serial.as_deref(), Some("NAD31X9Z"));
        assert_eq!(media.identity.model.as_deref(), Some("FireCuda HDD"));
        assert_eq!(media.identity.size_bytes, Some(2_000_398_933_504));
        assert_eq!(media.partition_bytes, Some(998_579_896_320));
        assert_eq!(media.mountpoint, None);
        assert!(media.external);
        assert_eq!(media.transport.as_deref(), Some("usb"));
    }

    #[test]
    fn mounted_partition_reports_its_mount_point_and_string_flags_work() {
        let found = parse_filesystems(LSBLK.as_bytes());
        let storage = &found[1];
        assert_eq!(
            storage.mountpoint,
            Some(PathBuf::from("/run/media/me/Storage"))
        );
        assert!(storage.external, "hotplug \"1\" string counts");
        let internal = &found[2];
        assert!(!internal.external);
        assert_eq!(internal.transport.as_deref(), Some("sata"));
    }

    fn sandbox_disk(uuid: &str, mount: Option<&str>, external: bool) -> DetectedFs {
        let mut d = fs("/dev/sdx1", uuid, mount);
        d.external = external;
        d.identity.media = Some(if external {
            MediaKind::External
        } else {
            MediaKind::Internal
        });
        d
    }

    #[test]
    fn sandbox_list_drops_system_disks_and_finds_by_path_and_uuid() {
        set_sandbox_volumes(vec![
            sandbox_disk("home", Some("/home"), false),
            sandbox_disk("boot", Some("/boot/efi"), false),
            sandbox_disk("media", Some("/run/media/me/Media"), true),
            sandbox_disk("nested", Some("/run/media/me/Media/inner"), true),
            sandbox_disk("shelf", None, true),
        ]);
        let all = sandbox_volumes();
        assert_eq!(all.len(), 3, "the running system's disks are left out");
        assert_eq!(
            sandbox_mount("media"),
            Some(PathBuf::from("/run/media/me/Media"))
        );
        assert_eq!(sandbox_mount("shelf"), None, "not mounted");
        assert_eq!(sandbox_mount("home"), None);
        let id = |p: &str| identity_for_path(&all, Path::new(p)).and_then(|i| i.fs_uuid);
        assert_eq!(
            id("/run/media/me/Media/photos/a.jpg").as_deref(),
            Some("media")
        );
        assert_eq!(
            id("/run/media/me/Media/inner/x").as_deref(),
            Some("nested"),
            "the deepest mount wins"
        );
        assert_eq!(id("/run/media/me/Other"), None);
        assert_eq!(id("/run/media/me/MediaX/a"), None, "whole path parts only");
        set_sandbox_volumes(Vec::new());
    }

    #[test]
    fn mount_table_gives_the_type_even_for_names_with_spaces() {
        let table = "\
36 35 8:1 / /run/media/me/Media rw,nosuid - ext4 /dev/sda1 rw
37 35 8:2 / /run/media/me/My\\040Disk rw,nosuid - exfat /dev/sda2 rw
";
        assert_eq!(
            mount_fs_type(table, Path::new("/run/media/me/Media")).as_deref(),
            Some("ext4")
        );
        assert_eq!(
            mount_fs_type(table, Path::new("/run/media/me/My Disk")).as_deref(),
            Some("exfat")
        );
        assert_eq!(mount_fs_type(table, Path::new("/nope")), None);
    }

    #[test]
    fn sandbox_marker_decides_in_flatpak() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(".flatpak-info");
        assert!(!in_flatpak_at(&marker));
        std::fs::write(&marker, "[Application]\n").unwrap();
        assert!(in_flatpak_at(&marker));
    }

    #[test]
    fn udisks_output_parsing() {
        assert_eq!(
            parse_udisks_mount("Mounted /dev/sda1 at /run/media/me/Media.\n", ""),
            Some(PathBuf::from("/run/media/me/Media"))
        );
        assert_eq!(
            parse_udisks_mount(
                "",
                "Error mounting /dev/sda1: ...AlreadyMounted: Device /dev/sda1 is already mounted at `/run/media/me/Media'.\n"
            ),
            Some(PathBuf::from("/run/media/me/Media"))
        );
        assert_eq!(parse_udisks_mount("", "Not authorized"), None);
    }

    fn fs(device: &str, uuid: &str, mount: Option<&str>) -> DetectedFs {
        DetectedFs {
            device: device.into(),
            identity: DiskIdentity {
                fs_uuid: Some(uuid.into()),
                ..Default::default()
            },
            partition_bytes: None,
            mountpoint: mount.map(PathBuf::from),
            capacity_bytes: None,
            used_bytes: None,
            external: true,
            transport: None,
        }
    }

    #[test]
    fn plan_uses_a_known_mount_first() {
        let plan = plan_mount(Some("/mnt/x".into()), Some("U"), &[]);
        assert_eq!(plan, MountPlan::Use("/mnt/x".into()));
    }

    #[test]
    fn plan_finds_mounted_and_unmounted_disks() {
        let found = [
            fs("/dev/sdb1", "A", Some("/run/media/a")),
            fs("/dev/sdc1", "B", None),
        ];
        assert_eq!(
            plan_mount(None, Some("A"), &found),
            MountPlan::Use("/run/media/a".into())
        );
        assert_eq!(
            plan_mount(None, Some("B"), &found),
            MountPlan::Mount("/dev/sdc1".into())
        );
    }

    #[test]
    fn plan_never_asks_for_a_folder_when_a_known_disk_is_on_the_shelf() {
        let found = [fs("/dev/sdb1", "A", Some("/run/media/a"))];
        assert_eq!(
            plan_mount(None, Some("SHELVED"), &found),
            MountPlan::NotPlugged
        );
        assert_eq!(
            plan_mount(None, Some("SHELVED"), &[]),
            MountPlan::NotPlugged
        );
    }

    #[test]
    fn plan_asks_only_when_the_disk_has_no_identity() {
        assert_eq!(plan_mount(None, None, &[]), MountPlan::Ask);
    }
}
