//! Locating (and, with network, fetching) the OCCT 8.0.2 prefix.
//!
//! The same prefix compiles the edition (`OpenCASCADE_DIR`/`OCCT_INCLUDE_DIR`) and
//! is walked by `bundle --occt`, so [`resolve`] is the one source of truth. A
//! fetched prefix lives at `.occt/prefix`, extracted from FerroCAD's `occt-dist`
//! release by `tools/occt-prepare.sh` (the recipe in
//! `docs/developer/architecture/occt-bundling.md`); `target/occt-runtime/<triple>/prefix.txt`
//! records the prefix `xtask occt` last resolved so a later `bundle --offline`
//! finds it without repeating the search.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The OCCT release the workspace pins (`docs/developer/architecture/occt-bundling.md`).
pub const PINNED_VERSION: &str = "8.0.2";

/// `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, …
pub fn triple() -> String {
    format!(
        "{}-{}",
        std::env::consts::ARCH,
        match std::env::consts::OS {
            "linux" => "unknown-linux-gnu",
            "macos" => "apple-darwin",
            "windows" => "pc-windows-msvc",
            other => other,
        }
    )
}

/// Where `xtask occt` records the resolved prefix.
pub fn marker_path(root: &Path) -> PathBuf {
    root.join("target")
        .join("occt-runtime")
        .join(triple())
        .join("prefix.txt")
}

/// The directory holding the shared libraries (plural because a prefix may nest
/// them: conda-forge Windows under `Library/`, our `occt-dist` Windows release
/// under `win64/vc14/`).
pub fn lib_dirs(prefix: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        dirs.push(prefix.join("Library").join("bin"));
        dirs.push(prefix.join("Library").join("lib"));
        dirs.push(prefix.join("win64").join("vc14").join("bin"));
        dirs.push(prefix.join("win64").join("vc14").join("lib"));
        dirs.push(prefix.join("bin"));
        dirs.push(prefix.join("lib"));
    } else {
        dirs.push(prefix.join("lib"));
        dirs.push(prefix.join("lib64"));
    }
    dirs
}

/// The include directory that holds `Standard_Version.hxx`.
pub fn include_dir(prefix: &Path) -> Option<PathBuf> {
    [
        prefix.join("include").join("opencascade"),
        prefix.join("Library").join("include").join("opencascade"),
        prefix.join("include"),
        // `occt-dist`'s Windows asset keeps the headers at `inc/`.
        prefix.join("inc"),
    ]
    .into_iter()
    .find(|candidate| candidate.join("Standard_Version.hxx").is_file())
}

/// `7.8.1`, read from the prefix's `Standard_Version.hxx`.
pub fn version(prefix: &Path) -> Option<String> {
    let include = include_dir(prefix)?;
    let text = fs::read_to_string(include.join("Standard_Version.hxx")).ok()?;
    let mut parts = [None; 3];
    let fields = [
        ("OCC_VERSION_MAJOR", 0),
        ("OCC_VERSION_MINOR", 1),
        ("OCC_VERSION_MAINTENANCE", 2),
    ];
    for line in text.lines() {
        let line = line.trim();
        for (name, index) in &fields {
            if let Some(rest) = line.strip_prefix(&format!("#define {name}")) {
                parts[*index] = parts[*index].or_else(|| rest.trim().parse::<u32>().ok());
            }
        }
    }
    match parts {
        [Some(major), Some(minor), Some(patch)] => Some(format!("{major}.{minor}.{patch}")),
        _ => None,
    }
}

/// OCCT's license text and linking exception, as `(source, destination name)`.
///
/// `bundle --occt` copies these under `LICENSES/` (the exception is part of the
/// license, so it ships beside the text).
pub fn license_files(prefix: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut found = Vec::new();
    for base in [
        prefix.join("share").join("doc").join("opencascade"),
        prefix
            .join("Library")
            .join("share")
            .join("doc")
            .join("opencascade"),
        prefix.join("share").join("licenses").join("occt"),
        // `occt-dist`'s Windows asset keeps the license texts at the root.
        prefix.to_path_buf(),
    ] {
        for (name, destination) in [
            ("LICENSE_LGPL_21.txt", "OCCT-LGPL-2.1.txt"),
            ("OCCT_LGPL_EXCEPTION.txt", "OCCT-LGPL-EXCEPTION.txt"),
        ] {
            let source = base.join(name);
            if source.is_file() && !found.iter().any(|(_, d)| *d == destination) {
                found.push((source, destination));
            }
        }
    }
    found
}

/// Resolve an OCCT prefix.
///
/// Order: an explicit `--occt-prefix`, the environment
/// (`FERROCAD_OCCT_PREFIX`, `OCCT_ROOT`, `CASROOT`, `OpenCASCADE_DIR`), the
/// workspace's fetched `.occt/prefix`, then the marker `xtask occt` wrote. With
/// `offline` the search stops there and reports every location it tried; without
/// it, a missing prefix is fetched with `tools/occt-prepare.sh` (the pinned
/// `occt-dist` release).
pub fn resolve(root: &Path, explicit: Option<&Path>, offline: bool) -> Result<PathBuf, String> {
    // An explicit `--occt-prefix` is a decision, not a hint: report a bad path
    // instead of falling through to the workspace prefix (which would silently
    // bundle a different OCCT than the caller asked for).
    if let Some(path) = explicit {
        return validate(path).map_err(|reason| {
            format!(
                "--occt-prefix {} is not a usable OCCT {PINNED_VERSION} prefix: {reason}",
                path.display()
            )
        });
    }

    let mut tried = Vec::new();
    let mut candidates = Vec::new();
    for variable in ["FERROCAD_OCCT_PREFIX", "OCCT_ROOT", "CASROOT"] {
        if let Some(value) = std::env::var_os(variable) {
            candidates.push(PathBuf::from(value));
        }
    }
    if let Some(value) = std::env::var_os("OpenCASCADE_DIR") {
        let cmake = PathBuf::from(value);
        // `.occt/prefix/lib/cmake/opencascade` -> `.occt/prefix`.
        let prefix = if cmake.ends_with("lib/cmake/opencascade") {
            cmake
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or(cmake)
        } else {
            cmake
        };
        candidates.push(prefix);
    }
    candidates.push(root.join(".occt").join("prefix"));
    if let Ok(marker) = fs::read_to_string(marker_path(root)) {
        let path = PathBuf::from(marker.trim());
        if !path.as_os_str().is_empty() {
            candidates.push(path);
        }
    }

    for candidate in candidates {
        match validate(&candidate) {
            Ok(prefix) => return Ok(prefix),
            Err(reason) => tried.push(format!("{} ({reason})", candidate.display())),
        }
    }

    if offline {
        return Err(format!(
            "no OCCT {PINNED_VERSION} prefix found; tried:\n  {}\n\
             Pass --occt-prefix DIR, set FERROCAD_OCCT_PREFIX, or fetch one with \
             `cargo xtask occt` (needs network).",
            tried.join("\n  ")
        ));
    }

    eprintln!("== fetching OCCT {PINNED_VERSION} (occt-dist) ==");
    fetch(root)?;
    validate(&root.join(".occt").join("prefix")).map_err(|reason| {
        format!(
            "fetched {}, but it is not a usable OCCT prefix: {reason}",
            root.join(".occt/prefix").display()
        )
    })
}

/// A usable prefix has a library directory and `Standard_Version.hxx`.
pub fn validate(prefix: &Path) -> Result<PathBuf, String> {
    if !prefix.is_dir() {
        return Err("no such directory".to_string());
    }
    if !lib_dirs(prefix).iter().any(|dir| dir.is_dir()) {
        return Err("no lib/ directory".to_string());
    }
    if include_dir(prefix).is_none() {
        return Err("no include/opencascade/Standard_Version.hxx".to_string());
    }
    Ok(prefix
        .canonicalize()
        .unwrap_or_else(|_| prefix.to_path_buf()))
}

/// Fetch the pinned `occt-dist` prefix into `.occt/prefix`.
///
/// The release tag and per-triple archive hash live in
/// `tools/occt-prepare.sh` — the same pin the release workflow and the wasm
/// prefix use — so there is one place to bump. `bundle --offline` never calls
/// this; the release workflow may fetch the prefix itself and pass
/// `--occt-prefix` instead.
fn fetch(root: &Path) -> Result<(), String> {
    let status = Command::new("sh")
        .arg("tools/occt-prepare.sh")
        .current_dir(root)
        .status()
        .map_err(|error| format!("failed to run tools/occt-prepare.sh: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("tools/occt-prepare.sh failed".to_string())
    }
}
