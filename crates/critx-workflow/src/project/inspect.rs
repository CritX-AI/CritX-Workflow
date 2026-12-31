//! Inspect filenames and bounded source excerpts without invoking a build system.

use super::{Language, Result};
use crate::{RepositoryRoot, workspace::portable_relative};
use critx_wire::{Digest, Limits};
use std::{collections::BTreeSet, fs, io::Read as _, path::PathBuf, time::SystemTime};

#[derive(Debug, Default)]
pub(super) struct Layout {
    pub languages: Vec<Language>,
    pub systems: BTreeSet<&'static str>,
    pub detected: BTreeSet<&'static str>,
    pub inputs: BTreeSet<String>,
}

impl Layout {
    pub fn new(language: Language) -> Self {
        let languages = if language == Language::Polyglot {
            vec![Language::C, Language::Cpp, Language::Rust]
        } else {
            vec![language]
        };
        Self {
            languages,
            ..Self::default()
        }
    }

    pub fn has(&self, language: Language) -> bool {
        self.languages.contains(&language)
    }

    pub fn language(&self) -> Language {
        match self.languages.as_slice() {
            [one] => *one,
            _ => Language::Polyglot,
        }
    }

    pub fn first(&self, extensions: &[&str]) -> Option<&str> {
        self.inputs
            .iter()
            .find(|k| extensions.contains(&extension(k)))
            .map(String::as_str)
    }

    fn discover(&mut self, name: &str, key: &str, prefix: &[u8]) {
        let ext = extension(key);
        let text = String::from_utf8_lossy(prefix);
        let feature = match name {
            "Cargo.toml" => {
                self.systems.insert("cargo");
                Some("Cargo.toml")
            }
            "Cargo.lock" => Some("Cargo.lock"),
            "rust-toolchain.toml" | "rust-toolchain" => Some("rust-toolchain"),
            "CMakeLists.txt" => {
                self.systems.insert("cmake");
                Some("CMakeLists.txt")
            }
            "CMakePresets.json" => Some("CMakePresets.json"),
            "Makefile" | "GNUmakefile" => {
                self.systems.insert("make");
                Some("Makefile")
            }
            "compile_commands.json" => Some("compile_commands.json"),
            ".clang-tidy" => Some("clang-tidy"),
            "clippy.toml" | ".clippy.toml" => Some("clippy"),
            "proof-tools.toml" => Some("proof-tools.toml"),
            "lean-toolchain" | "lakefile.toml" => Some("lean"),
            "nextest.toml" => Some("nextest"),
            "unity.h" => Some("unity"),
            _ => None,
        };
        if let Some(feature) = feature {
            self.detected.insert(feature);
        }
        let source = matches!(
            ext,
            "c" | "h"
                | "C"
                | "cpp"
                | "cc"
                | "cxx"
                | "hpp"
                | "hh"
                | "hxx"
                | "rs"
                | "lean"
                | "smt2"
                | "cmake"
        );
        if feature.is_some() || source || matches!(key, ".cargo/config.toml" | ".cargo/config") {
            self.inputs.insert(key.to_owned());
        }
        if !(source || feature.is_some()) {
            return;
        }
        for (marker, kind) in [
            ("#[test]", "tests"),
            ("add_test(", "tests"),
            ("include(CTest)", "ctest"),
            ("enable_testing(", "ctest"),
            ("CXX", "CXX"),
            ("gtest", "gtest"),
            ("GTest", "gtest"),
            ("unity.h", "unity"),
            ("LLVMFuzzerTestOneInput", "fuzz"),
            ("fuzz_target!", "fuzz"),
            ("kani::", "kani"),
            ("__CPROVER", "cbmc"),
            ("/*@", "frama-c-wp"),
            ("cppcheck", "cppcheck"),
            ("miri", "miri"),
        ] {
            if text.contains(marker) {
                self.detected.insert(kind);
            }
        }
        if ext == "lean" {
            self.detected.insert("lean");
        }
        if ext == "smt2" {
            self.detected.insert("z3");
        }
    }

    fn finish(&mut self) -> Result<()> {
        if self.first(&["c"]).is_some() {
            self.languages.push(Language::C);
        }
        if self
            .first(&["C", "cpp", "cc", "cxx", "hpp", "hh", "hxx"])
            .is_some()
            || self.detected.contains("gtest")
            || self.detected.contains("CXX")
        {
            self.languages.push(Language::Cpp);
        }
        if self.languages.is_empty()
            && (self.first(&["h"]).is_some()
                || self.systems.contains("cmake")
                || self.systems.contains("make")
                || self.detected.contains("compile_commands.json"))
        {
            self.languages.push(Language::C);
        }
        if self.systems.contains("cargo") || self.first(&["rs"]).is_some() {
            self.languages.push(Language::Rust);
        }
        if self.languages.is_empty() {
            return Err("select a C, C++ or Rust source tree with a manifest or sources".into());
        }
        Ok(())
    }
}

fn extension(name: &str) -> &str {
    name.rsplit_once('.').map_or("", |(_, ext)| ext)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Entry {
    path: PathBuf,
    length: u64,
    modified: SystemTime,
    digest: Option<Digest>,
}

// Preserve the whole subject observation for attachment, including hidden files,
// empty directories and Git metadata. Never follow links or stage these exclusions.
pub(super) fn inspect(root: &RepositoryRoot, snapshot: bool) -> Result<(Layout, Vec<Entry>)> {
    let limits = Limits::default().artifacts;
    let mut left = limits.max_total_bytes;
    let mut count = 0;
    let mut layout = Layout::default();
    let mut observed = Vec::new();
    if snapshot {
        let meta = root.canonical_path().metadata()?;
        observed.push(Entry {
            path: PathBuf::new(),
            length: meta.len(),
            modified: meta.modified()?,
            digest: None,
        });
    }
    let mut dirs = vec![(root.canonical_path().to_owned(), true)];
    while let Some((dir, selected)) = dirs.pop() {
        for entry in dir.read_dir()? {
            count += 1;
            bound("artifacts/max_files", count, limits.max_files as u64)?;
            let path = entry?.path();
            let relative = path.strip_prefix(root.canonical_path())?;
            bound(
                "project/max_depth",
                relative.components().count() as u64,
                64,
            )?;
            bound(
                "project/max_path_bytes",
                relative.as_os_str().len() as u64,
                4096,
            )?;
            let meta = path.symlink_metadata()?;
            if snapshot {
                let digest = if meta.is_file() {
                    charge(&mut left, meta.len(), limits.max_file_bytes)?;
                    Some(Digest::from_reader(
                        fs::File::open(&path)?.take(meta.len()),
                    )?)
                } else {
                    None
                };
                observed.push(Entry {
                    path: relative.to_owned(),
                    length: meta.len(),
                    modified: meta.modified()?,
                    digest,
                });
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if meta.is_dir() {
                let include = selected
                    && (!name.starts_with('.') || matches!(name, ".cargo" | ".config"))
                    && !matches!(name, "target" | "build" | "node_modules" | "dist" | "out")
                    && !path.join("inventory.json").is_file();
                if include {
                    for kind in ["tests", "proofs", "kani", "cbmc", "lean", "fuzz"] {
                        if name == kind {
                            layout.detected.insert(kind);
                        }
                    }
                }
                if include || snapshot {
                    dirs.push((path, include));
                }
            } else if selected && meta.is_file() {
                let key = portable_relative(relative)?;
                let key = key.to_str().ok_or("non-UTF-8 input")?;
                let mut prefix = Vec::new();
                if matches!(
                    extension(name),
                    "rs" | "c" | "C" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "hh" | "hxx"
                ) || matches!(name, "CMakeLists.txt" | "Makefile" | "Cargo.toml")
                {
                    let size = meta.len().min(64 * 1024);
                    if !snapshot {
                        charge(&mut left, size, limits.max_file_bytes)?;
                    }
                    fs::File::open(&path)?.take(size).read_to_end(&mut prefix)?;
                }
                layout.discover(name, key, &prefix);
            }
        }
    }
    observed.sort_by(|a, b| a.path.cmp(&b.path));
    layout.finish()?;
    Ok((layout, observed))
}

pub(super) fn bound(budget: &'static str, observed: u64, ceiling: u64) -> Result<()> {
    if observed > ceiling {
        return Err(crate::ToolingError::LimitExceeded {
            path: "project".into(),
            budget,
            observed,
            ceiling,
        }
        .into());
    }
    Ok(())
}

pub(super) fn charge(left: &mut u64, size: u64, ceiling: u64) -> Result<()> {
    bound("artifacts/max_file_bytes", size, ceiling)?;
    let total = Limits::default().artifacts.max_total_bytes;
    bound(
        "artifacts/max_total_bytes",
        total.saturating_sub(*left).saturating_add(size),
        total,
    )?;
    *left = left
        .checked_sub(size)
        .ok_or("project byte accounting overflow")?;
    Ok(())
}
