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

// These tests take their directories as arguments instead of reading
// `$XDG_RUNTIME_DIR`/`$HOME`: packaging sandboxes (Nix, among others) build
// with no runtime dir and a home that does not exist.
#[test]
fn write_private_file_is_exclusive_and_private() {
    use std::os::unix::fs::PermissionsExt;

    let base = tempfile::tempdir().unwrap();
    let dir = private_work_dir_in(base.path()).unwrap();
    assert_eq!(dir, base.path().join("vm-curator").join("run"));
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let path = write_private_file_in(&dir, "test.sh", "#!/bin/sh\n", 0o700).unwrap();
    assert_eq!(path, dir.join("test.sh"));
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o700
    );

    // A symlink planted at the path is replaced, never written through.
    let victim = dir.join("victim");
    std::fs::write(&victim, "untouched").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    write_private_file_in(&dir, "test.sh", "new", 0o600).unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
}

#[test]
fn private_work_dir_tightens_an_existing_directory() {
    use std::os::unix::fs::PermissionsExt;

    let base = tempfile::tempdir().unwrap();
    let dir = base.path().join("vm-curator").join("run");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(private_work_dir_in(base.path()).unwrap(), dir);
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn private_base_dir_prefers_runtime_dir_and_never_falls_back_to_tmp() {
    let runtime = tempfile::tempdir().unwrap();
    let config = PathBuf::from("/home/user/.config");

    // A usable runtime dir wins.
    assert_eq!(
        private_base_dir(Some(runtime.path().into()), Some(config.clone())),
        Some(runtime.path().to_path_buf())
    );
    // Unset, relative or missing runtime dirs fall back to the config dir.
    assert_eq!(
        private_base_dir(None, Some(config.clone())),
        Some(config.clone())
    );
    assert_eq!(
        private_base_dir(Some("relative/run".into()), Some(config.clone())),
        Some(config.clone())
    );
    assert_eq!(
        private_base_dir(Some("/nonexistent/run/12345".into()), Some(config.clone())),
        Some(config)
    );
    // With neither there is no answer, rather than a shared temp directory.
    assert_eq!(private_base_dir(None, None), None);
    assert_eq!(
        private_base_dir(Some("/nonexistent/run/12345".into()), None),
        None
    );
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
