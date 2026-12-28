//! Filesystem utilities
//!
//! Provides helpers for filesystem detection and optimization,
//! particularly for BTRFS copy-on-write handling.

use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

/// BTRFS filesystem magic number (used by statfs)
const BTRFS_SUPER_MAGIC: i64 = 0x9123683E;

/// Check if a path is on a BTRFS filesystem
pub fn is_btrfs(path: &Path) -> bool {
    // Use stat -f to get filesystem type
    // This is more portable than using libc statfs directly
    let output = Command::new("stat")
        .args(["-f", "-c", "%t", "--"])
        .arg(path)
        .output();

    match output {
        Ok(output) if output.status.success() => {
            let fs_type = String::from_utf8_lossy(&output.stdout).trim().to_string();
            // stat -f -c %t returns the filesystem type in hex
            let expected = format!("{:x}", BTRFS_SUPER_MAGIC);
            fs_type.to_lowercase() == expected
        }
        _ => {
            // Fallback: check /proc/mounts
            is_btrfs_from_mounts(path)
        }
    }
}

/// Fallback BTRFS detection using /proc/mounts
fn is_btrfs_from_mounts(path: &Path) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return false;
    };

    // Canonicalize path for comparison
    let path = match path.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            // Path doesn't exist yet, try parent
            if let Some(parent) = path.parent() {
                match parent.canonicalize() {
                    Ok(p) => p,
                    Err(_) => return false,
                }
            } else {
                return false;
            }
        }
    };

    let path_str = path.to_string_lossy();

    // Find the mount point that contains our path
    // Sort by mount point length (longest first) to find the most specific match
    let mut mount_entries: Vec<(&str, &str)> = mounts
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3 {
                Some((parts[1], parts[2])) // mount_point, fs_type
            } else {
                None
            }
        })
        .collect();

    mount_entries.sort_by_key(|e| std::cmp::Reverse(e.0.len()));

    for (mount_point, fs_type) in mount_entries {
        if path_str.starts_with(mount_point) || mount_point == "/" {
            return fs_type == "btrfs";
        }
    }

    false
}

/// Disable copy-on-write on a directory using chattr +C
///
/// This should be called on newly created directories BEFORE any files
/// are created in them, as the attribute only affects new files.
pub fn disable_cow(path: &Path) -> Result<()> {
    let output = Command::new("chattr")
        .args(["+C", "--"])
        .arg(path)
        .output()
        .context("Failed to run chattr command")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        // Don't fail if chattr isn't available or permission denied
        // Just log and continue - this is an optimization, not critical
        if !stderr.contains("Operation not supported") && !stderr.contains("Inappropriate ioctl") {
            anyhow::bail!("chattr +C failed: {}", stderr.trim());
        }
    }

    Ok(())
}

/// Set up a VM library directory with appropriate filesystem optimizations
///
/// Creates the directory if it doesn't exist, and disables BTRFS copy-on-write
/// if the filesystem is BTRFS. This prevents performance degradation from
/// double copy-on-write (BTRFS CoW + qcow2 CoW).
///
/// Returns Ok(true) if CoW was disabled, Ok(false) if not needed or not possible.
pub fn setup_vm_directory(path: &Path) -> Result<bool> {
    // Create directory if it doesn't exist
    std::fs::create_dir_all(path)
        .with_context(|| format!("Failed to create directory {:?}", path))?;

    // Check if BTRFS and disable CoW
    if is_btrfs(path) {
        match disable_cow(path) {
            Ok(()) => return Ok(true),
            Err(e) => {
                // Log but don't fail - CoW disable is an optimization
                eprintln!("Warning: Could not disable copy-on-write: {}", e);
            }
        }
    }

    Ok(false)
}

/// A directory only this user can write to, for files that are later run or
/// read with elevated privileges.
///
/// World-writable `/tmp` is the wrong place for those: with a predictable
/// name another local user can pre-create or swap the file between our write
/// and the `sudo`/`pkexec` that consumes it. `$XDG_RUNTIME_DIR` is a per-user
/// `0700` tmpfs; the fallback is a `0700` directory under the user's config.
pub fn private_work_dir() -> std::io::Result<std::path::PathBuf> {
    let base = private_base_dir(std::env::var_os("XDG_RUNTIME_DIR"), dirs::config_dir())
        .ok_or_else(|| std::io::Error::other("no runtime or config directory available"))?;
    private_work_dir_in(&base)
}

/// Pick the parent of the private directory: `runtime_dir` (the value of
/// `$XDG_RUNTIME_DIR`) when it names an existing absolute directory, else
/// `config_dir`. Never a shared temp directory.
fn private_base_dir(
    runtime_dir: Option<std::ffi::OsString>,
    config_dir: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    runtime_dir
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .or(config_dir)
}

/// Create `base/vm-curator/run` (and parents) and restrict it to `0700`.
fn private_work_dir_in(base: &Path) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let dir = base.join("vm-curator").join("run");
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

/// Write `content` to `name` inside [`private_work_dir`] with permission
/// bits `mode`, replacing any earlier file of that name. The file is created
/// exclusively (`O_EXCL`), so a symlink planted at the path is never followed.
pub fn write_private_file(
    name: &str,
    content: &str,
    mode: u32,
) -> std::io::Result<std::path::PathBuf> {
    write_private_file_in(&private_work_dir()?, name, content, mode)
}

/// [`write_private_file`] against an explicit directory.
fn write_private_file_in(
    dir: &Path,
    name: &str,
    content: &str,
    mode: u32,
) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let path = dir.join(name);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&path)?;
    file.write_all(content.as_bytes())?;
    Ok(path)
}

/// Locate an executable the way a shell would, without spawning `which`.
///
/// A name containing `/` is checked as a path; otherwise each `$PATH` entry
/// is tried in order. Only regular files with an execute bit count.
pub fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    fn is_executable(path: &Path) -> bool {
        std::fs::metadata(path)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }

    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        let path = std::path::PathBuf::from(name);
        return is_executable(&path).then_some(path);
    }
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

#[cfg(test)]
#[path = "tests/fs.rs"]
mod tests;
