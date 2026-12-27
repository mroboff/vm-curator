use super::*;
use std::path::PathBuf;

#[test]
fn test_is_btrfs_nonexistent() {
    // Should not panic on non-existent path; the bool value depends on the
    // root filesystem type, so we only assert that the call returns cleanly.
    let _result = is_btrfs(&PathBuf::from("/nonexistent/path/12345"));
}

#[test]
fn test_is_btrfs_root() {
    // Should work on root
    let _result = is_btrfs(&PathBuf::from("/"));
    // Just verify it doesn't panic
}

#[test]
fn write_private_file_is_exclusive_and_private() {
    use std::os::unix::fs::PermissionsExt;

    let name = format!("test-{}.sh", std::process::id());
    let path = write_private_file(&name, "#!/bin/sh\n", 0o700).unwrap();
    let dir = path.parent().unwrap();
    assert_eq!(
        std::fs::metadata(dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(
        !path.starts_with("/tmp"),
        "must not live in world-writable /tmp"
    );
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // A symlink planted at the path is replaced, never written through.
    let victim = dir.join(format!("victim-{}", std::process::id()));
    std::fs::write(&victim, "untouched").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    write_private_file(&name, "new", 0o600).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");

    std::fs::remove_file(&path).unwrap();
    std::fs::remove_file(&victim).unwrap();
}

#[test]
fn find_in_path_matches_shell_lookup() {
    use std::os::unix::fs::PermissionsExt;

    // `sh` is on PATH wherever these tests can run.
    let sh = find_in_path("sh").expect("sh on PATH");
    assert!(sh.is_absolute() && sh.ends_with("sh"));
    assert!(find_in_path("definitely-not-a-real-command-xyz").is_none());
    assert!(find_in_path("").is_none());

    // Paths are checked directly, and a non-executable file does not count.
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("tool");
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    assert!(find_in_path(tool.to_str().unwrap()).is_none());
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(find_in_path(tool.to_str().unwrap()), Some(tool));
    // A directory is not an executable.
    assert!(find_in_path(dir.path().to_str().unwrap()).is_none());
}
