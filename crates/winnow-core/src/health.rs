//! Drive health from SMART data (read through `smartctl --json`).
//!
//! SMART is only a hint: a drive can pass and still hold corrupt files, which
//! is why the catalog also has a content verify pass. Here we turn the raw
//! SMART output into a small report with a plain verdict and the reasons
//! behind it, and compare against the previous snapshot to spot trends.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::catalog::{dev_major, dev_minor, lsblk_json};

#[derive(Debug, Error)]
pub enum HealthError {
    #[error("smartctl not found; install smartmontools")]
    SmartctlMissing,
    #[error("could not run smartctl: {0}")]
    Io(#[from] std::io::Error),
    #[error("smartctl output was not valid JSON: {0}")]
    Parse(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Healthy,
    /// Something to watch; copy important data elsewhere soon.
    Warning,
    /// The drive reports failure or is actively getting worse.
    Failing,
    /// No usable SMART data (no permission, or an enclosure hides it).
    Unknown,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Healthy => "healthy",
            Verdict::Warning => "warning",
            Verdict::Failing => "failing",
            Verdict::Unknown => "unknown",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "healthy" => Verdict::Healthy,
            "warning" => Verdict::Warning,
            "failing" => Verdict::Failing,
            _ => Verdict::Unknown,
        }
    }
}

/// One SMART snapshot, reduced to the numbers that predict trouble.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthReport {
    pub taken: i64,
    pub device: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    /// The drive's own overall pass/fail verdict, when it gives one.
    pub smart_passed: Option<bool>,
    pub temperature_c: Option<i64>,
    pub power_on_hours: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub offline_uncorrectable: Option<u64>,
    pub crc_errors: Option<u64>,
    pub nvme_percent_used: Option<u64>,
    pub nvme_media_errors: Option<u64>,
    pub nvme_critical_warning: Option<u64>,
    pub verdict: Verdict,
    pub reasons: Vec<String>,
}

/// Parse `smartctl --json` output. Always succeeds on valid JSON: missing data
/// gives [`Verdict::Unknown`] with smartctl's own message as the reason.
pub fn parse_smartctl(json: &[u8], device: &str, taken: i64) -> Result<HealthReport, HealthError> {
    let v: Value = serde_json::from_slice(json)?;
    let text = |p: &str| v.pointer(p).and_then(Value::as_str).map(str::to_string);
    let num = |p: &str| v.pointer(p).and_then(Value::as_u64);

    let mut report = HealthReport {
        taken,
        device: device.to_string(),
        model: text("/model_name"),
        serial: text("/serial_number"),
        smart_passed: v.pointer("/smart_status/passed").and_then(Value::as_bool),
        temperature_c: v.pointer("/temperature/current").and_then(Value::as_i64),
        power_on_hours: num("/power_on_time/hours"),
        reallocated_sectors: None,
        pending_sectors: None,
        offline_uncorrectable: None,
        crc_errors: None,
        nvme_percent_used: num("/nvme_smart_health_information_log/percentage_used"),
        nvme_media_errors: num("/nvme_smart_health_information_log/media_errors"),
        nvme_critical_warning: num("/nvme_smart_health_information_log/critical_warning"),
        verdict: Verdict::Unknown,
        reasons: Vec::new(),
    };

    if let Some(table) = v
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in table {
            let raw = attr.pointer("/raw/value").and_then(Value::as_u64);
            match attr.get("id").and_then(Value::as_u64) {
                Some(5) => report.reallocated_sectors = raw,
                Some(197) => report.pending_sectors = raw,
                Some(198) => report.offline_uncorrectable = raw,
                Some(199) => report.crc_errors = raw,
                _ => {}
            }
        }
    }

    // Keep smartctl's own explanation when there is nothing to assess.
    if !has_data(&report) {
        let why = v
            .pointer("/smartctl/messages")
            .and_then(Value::as_array)
            .and_then(|m| m.first())
            .and_then(|m| m.get("string"))
            .and_then(Value::as_str)
            .unwrap_or("no SMART data returned")
            .to_string();
        report.reasons.push(why);
    }
    assess(&mut report, None);
    Ok(report)
}

fn has_data(r: &HealthReport) -> bool {
    r.smart_passed.is_some()
        || r.reallocated_sectors.is_some()
        || r.pending_sectors.is_some()
        || r.nvme_percent_used.is_some()
        || r.nvme_critical_warning.is_some()
}

/// Set `verdict` and `reasons`, optionally comparing with the previous snapshot.
///
/// Growth in reallocated, pending or uncorrectable sectors since the last
/// snapshot counts as failing: a drive that is still remapping sectors is on
/// its way out, even if its own overall verdict still says PASSED.
pub fn assess(report: &mut HealthReport, previous: Option<&HealthReport>) {
    if !has_data(report) {
        report.verdict = Verdict::Unknown;
        return;
    }
    let mut verdict = Verdict::Healthy;
    let mut reasons: Vec<String> = Vec::new();
    let mut raise = |to: Verdict, reason: String| {
        if to as u8 > verdict as u8 {
            verdict = to;
        }
        reasons.push(reason);
    };

    if report.smart_passed == Some(false) {
        raise(Verdict::Failing, "SMART overall assessment: FAILED".into());
    }
    let counters: [(&str, Option<u64>, Option<u64>); 3] = [
        (
            "reallocated sectors",
            report.reallocated_sectors,
            previous.and_then(|p| p.reallocated_sectors),
        ),
        (
            "pending sectors",
            report.pending_sectors,
            previous.and_then(|p| p.pending_sectors),
        ),
        (
            "offline uncorrectable sectors",
            report.offline_uncorrectable,
            previous.and_then(|p| p.offline_uncorrectable),
        ),
    ];
    for (name, now, before) in counters {
        match (now, before) {
            (Some(n), Some(b)) if n > b => raise(
                Verdict::Failing,
                format!("{name} grew from {b} to {n} since the last check"),
            ),
            (Some(n), _) if n > 0 => raise(Verdict::Warning, format!("{n} {name}")),
            _ => {}
        }
    }
    if report.crc_errors.unwrap_or(0) > 0 {
        raise(
            Verdict::Warning,
            format!(
                "{} interface CRC errors (often a bad cable or enclosure)",
                report.crc_errors.unwrap_or(0)
            ),
        );
    }
    if report.nvme_critical_warning.unwrap_or(0) != 0 {
        raise(Verdict::Failing, "NVMe critical warning flag is set".into());
    }
    if report.nvme_media_errors.unwrap_or(0) > 0 {
        raise(
            Verdict::Warning,
            format!(
                "{} NVMe media errors",
                report.nvme_media_errors.unwrap_or(0)
            ),
        );
    }
    if let Some(used) = report.nvme_percent_used {
        if used >= 100 {
            raise(Verdict::Failing, "NVMe endurance fully used".into());
        } else if used >= 90 {
            raise(Verdict::Warning, format!("NVMe endurance {used}% used"));
        }
    }
    report.verdict = verdict;
    report.reasons = reasons;
}

/// Run `smartctl` on a drive. `sudo` prefixes the command, since reading SMART
/// normally needs root; sudo then asks for the password in the user's terminal.
///
/// Returns the report and smartctl's raw JSON (kept for later re-analysis).
pub fn collect(
    device: &Path,
    use_sudo: bool,
    taken: i64,
) -> Result<(HealthReport, String), HealthError> {
    collect_elevated(device, use_sudo.then_some("sudo"), taken)
}

/// Like [`collect`], with any privilege helper in front of `smartctl`
/// (`sudo` in a terminal, `pkexec` from a desktop app, which shows the
/// system password dialog).
pub fn collect_elevated(
    device: &Path,
    elevate: Option<&str>,
    taken: i64,
) -> Result<(HealthReport, String), HealthError> {
    let dev = device.display().to_string();
    let first = run_smartctl(&dev, elevate, None)?;
    let mut report = parse_smartctl(&first, &dev, taken)?;
    let mut raw = first;
    if report.verdict == Verdict::Unknown {
        // Many USB-SATA bridges only answer when told the protocol.
        if let Ok(second) = run_smartctl(&dev, elevate, Some("sat")) {
            if let Ok(retry) = parse_smartctl(&second, &dev, taken) {
                if retry.verdict != Verdict::Unknown {
                    report = retry;
                    raw = second;
                }
            }
        }
    }
    Ok((report, String::from_utf8_lossy(&raw).into_owned()))
}

fn run_smartctl(
    dev: &str,
    elevate: Option<&str>,
    device_type: Option<&str>,
) -> Result<Vec<u8>, HealthError> {
    let mut cmd = match elevate {
        Some(helper) => {
            let mut c = Command::new(helper);
            c.arg("smartctl");
            c
        }
        None => Command::new("smartctl"),
    };
    cmd.args(["--json=c", "--all"]);
    if let Some(t) = device_type {
        cmd.args(["-d", t]);
    }
    cmd.arg(dev);
    // smartctl's exit status is a bitmask of findings, so non-zero is normal.
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HealthError::SmartctlMissing
        } else {
            HealthError::Io(e)
        }
    })?;
    Ok(out.stdout)
}

/// The whole-drive device node (e.g. `/dev/sdb`) behind the filesystem that
/// holds `path`, found by walking up from the partition through `lsblk`.
pub fn detect_drive_device(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dev = std::fs::metadata(path).ok()?.dev();
    let json = lsblk_json()?;
    parse_drive_device(&json, dev_major(dev), dev_minor(dev))
}

fn parse_drive_device(json: &[u8], major: u64, minor: u64) -> Option<PathBuf> {
    let v: Value = serde_json::from_slice(json).ok()?;
    let devices = v.get("blockdevices")?.as_array()?;
    let name_of = |d: &Value| d.get("name").and_then(Value::as_str).map(str::to_string);
    let parent_of = |d: &Value| d.get("pkname").and_then(Value::as_str).map(str::to_string);
    let wanted = format!("{major}:{minor}");
    let mut cur = devices
        .iter()
        .find(|d| d.get("maj:min").and_then(Value::as_str) == Some(wanted.as_str()))?;
    // Partition → disk; LUKS/LVM can add more levels.
    for _ in 0..8 {
        let Some(parent) = parent_of(cur) else { break };
        match devices
            .iter()
            .find(|d| name_of(d).as_deref() == Some(parent.as_str()))
        {
            Some(p) => cur = p,
            None => break,
        }
    }
    Some(PathBuf::from(format!("/dev/{}", name_of(cur)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ATA_OK: &str = r#"{
      "model_name":"WDC WD20EZRX","serial_number":"WD-ABC",
      "smart_status":{"passed":true},
      "temperature":{"current":34},"power_on_time":{"hours":41000},
      "ata_smart_attributes":{"table":[
        {"id":5,"name":"Reallocated_Sector_Ct","raw":{"value":0}},
        {"id":197,"name":"Current_Pending_Sector","raw":{"value":0}},
        {"id":198,"name":"Offline_Uncorrectable","raw":{"value":0}},
        {"id":199,"name":"UDMA_CRC_Error_Count","raw":{"value":0}}]}}"#;

    fn ata(realloc: u64, pending: u64) -> HealthReport {
        let json = ATA_OK
            .replace(
                r#""id":5,"name":"Reallocated_Sector_Ct","raw":{"value":0}"#,
                &format!(r#""id":5,"name":"Reallocated_Sector_Ct","raw":{{"value":{realloc}}}"#),
            )
            .replace(
                r#""id":197,"name":"Current_Pending_Sector","raw":{"value":0}"#,
                &format!(r#""id":197,"name":"Current_Pending_Sector","raw":{{"value":{pending}}}"#),
            );
        parse_smartctl(json.as_bytes(), "/dev/sdb", 1).unwrap()
    }

    #[test]
    fn clean_ata_drive_is_healthy() {
        let r = ata(0, 0);
        assert_eq!(r.verdict, Verdict::Healthy);
        assert_eq!(r.model.as_deref(), Some("WDC WD20EZRX"));
        assert_eq!(r.power_on_hours, Some(41000));
        assert_eq!(r.temperature_c, Some(34));
        assert!(r.reasons.is_empty());
    }

    #[test]
    fn reallocated_sectors_warn_and_growth_fails() {
        let now = ata(8, 0);
        assert_eq!(now.verdict, Verdict::Warning);

        let mut worse = ata(20, 0);
        assess(&mut worse, Some(&now));
        assert_eq!(worse.verdict, Verdict::Failing);
        assert!(worse.reasons.iter().any(|r| r.contains("from 8 to 20")));

        let mut same = ata(8, 0);
        assess(&mut same, Some(&now));
        assert_eq!(same.verdict, Verdict::Warning, "stable counters only warn");
    }

    #[test]
    fn failed_overall_status_is_failing_even_with_clean_counters() {
        let json = ATA_OK.replace(r#""passed":true"#, r#""passed":false"#);
        let r = parse_smartctl(json.as_bytes(), "/dev/sdb", 1).unwrap();
        assert_eq!(r.verdict, Verdict::Failing);
    }

    #[test]
    fn nvme_wear_and_media_errors() {
        let json = r#"{"smart_status":{"passed":true},
          "nvme_smart_health_information_log":
            {"critical_warning":0,"percentage_used":93,"media_errors":2}}"#;
        let r = parse_smartctl(json.as_bytes(), "/dev/nvme0", 1).unwrap();
        assert_eq!(r.verdict, Verdict::Warning);
        assert_eq!(r.reasons.len(), 2);
    }

    #[test]
    fn no_data_is_unknown_with_smartctls_reason() {
        let json = r#"{"smartctl":{"messages":[{"string":"Smartctl open device: /dev/sdb failed: Permission denied"}]}}"#;
        let r = parse_smartctl(json.as_bytes(), "/dev/sdb", 1).unwrap();
        assert_eq!(r.verdict, Verdict::Unknown);
        assert!(r.reasons[0].contains("Permission denied"));
    }

    #[test]
    fn drive_device_walks_up_to_whole_disk() {
        let json = br#"{"blockdevices":[
          {"name":"sdb","maj:min":"8:16","pkname":null},
          {"name":"sdb1","maj:min":"8:17","pkname":"sdb"},
          {"name":"luks-x","maj:min":"254:0","pkname":"sdb1"}]}"#;
        assert_eq!(
            parse_drive_device(json, 8, 17),
            Some(PathBuf::from("/dev/sdb"))
        );
        assert_eq!(
            parse_drive_device(json, 254, 0),
            Some(PathBuf::from("/dev/sdb"))
        );
        assert_eq!(parse_drive_device(json, 1, 1), None);
    }
}
