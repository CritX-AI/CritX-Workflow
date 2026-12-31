//! The unified hierarchy, as seen by this process after any scope transition.
use std::{fs, path::PathBuf};

pub(crate) fn current() -> Option<PathBuf> {
    let groups = fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = groups.lines().find_map(|line| line.strip_prefix("0::/"))?;
    Some(PathBuf::from("/sys/fs/cgroup").join(path))
}

pub(crate) fn ceiling(group: &std::path::Path, requested: u64) -> Option<u64> {
    fs::read_to_string(group.join("memory.max"))
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n <= requested)
}
