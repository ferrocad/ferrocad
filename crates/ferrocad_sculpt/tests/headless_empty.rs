//! Headless runs treat an empty document as an empty view.
//!
//! The window has drawn an empty document as an empty viewport since an edition with a
//! display provider owns the pane. The headless path must agree: `--stl` on an empty
//! `.ferrocad` is a successful zero-facet export, not the old "displayed no shapes (is
//! a display provider registered?)" error, which is only for an edition with no
//! display surface at all.
//!
//! The test spawns the edition's own binary so it exercises the real `--open` path
//! (bootstrap, open, close the sample, read the active document).

use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn workspace() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after the epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ferrocad_sculpt_headless_{stamp}"));
    std::fs::create_dir_all(&dir).expect("create the test workspace");
    dir
}

#[test]
fn an_empty_document_exports_an_empty_stage() {
    let dir = workspace();
    let document = dir.join("Empty.ferrocad");
    // The native serializer's shape for a document with no objects.
    std::fs::write(
        &document,
        r#"{"format": "ferrocad", "version": 1, "name": "Empty", "objects": []}"#,
    )
    .expect("write the empty document");
    let stl = dir.join("empty.stl");

    let output = Command::new(env!("CARGO_BIN_EXE_ferrocad_sculpt"))
        .arg("--open")
        .arg(&document)
        .arg("--stl")
        .arg(&stl)
        .output()
        .expect("run ferrocad_sculpt");
    assert!(
        output.status.success(),
        "status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("0 object(s)"), "{stdout}");

    let bytes = std::fs::read(&stl).expect("the STL was written");
    assert_eq!(bytes.len(), 84, "binary STL header + zero facets");
    assert_eq!(
        u32::from_le_bytes(bytes[80..84].try_into().unwrap()),
        0,
        "an empty stage has no facets"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
