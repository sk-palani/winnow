//! The administrator helper must refuse to run without pkexec, and say why as a
//! normal scan event. (The privilege drop itself needs root, so it is not tested here.)
#![cfg(feature = "elevated")]

use std::io::Read;
use std::process::{Command, Stdio};

use winnow_core::CatalogEvent;

#[test]
fn helper_without_pkexec_reports_an_interrupted_scan() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_winnow"))
        .arg("elevated-scan")
        .env_remove("PKEXEC_UID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    child.wait().unwrap();
    let event: CatalogEvent = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    match event {
        CatalogEvent::Interrupted(report) => assert!(report.reason.is_some()),
        other => panic!("unexpected {other:?}"),
    }
}
