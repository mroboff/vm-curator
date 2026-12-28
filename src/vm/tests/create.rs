use super::*;
use crate::wizard_types::{CreateWizardState, DiskAction};

#[test]
fn test_shell_escape_safe_strings() {
    // Safe strings should pass through unchanged
    assert_eq!(shell_escape("hello"), "hello");
    assert_eq!(shell_escape("path/to/file.iso"), "path/to/file.iso");
    assert_eq!(shell_escape("my-vm_name.qcow2"), "my-vm_name.qcow2");
}

#[test]
fn test_shell_escape_unsafe_strings() {
    // Strings with spaces
    assert_eq!(shell_escape("hello world"), "'hello world'");
    // Strings with quotes
    assert_eq!(shell_escape("it's a test"), "'it'\\''s a test'");
    // Strings with shell metacharacters
    assert_eq!(shell_escape("test; echo pwned"), "'test; echo pwned'");
    assert_eq!(shell_escape("$(whoami)"), "'$(whoami)'");
    assert_eq!(shell_escape("`whoami`"), "'`whoami`'");
    assert_eq!(
        shell_escape("test\"; echo pwned; echo \""),
        "'test\"; echo pwned; echo \"'"
    );
}

#[test]
fn test_generate_folder_name() {
    assert_eq!(
        CreateWizardState::generate_folder_name("Windows 10"),
        "windows-10"
    );
    assert_eq!(
        CreateWizardState::generate_folder_name("Debian GNU/Linux"),
        "debian-gnu-linux"
    );
    assert_eq!(
        CreateWizardState::generate_folder_name("MS-DOS 6.22"),
        "ms-dos-6-22"
    );
    assert_eq!(
        CreateWizardState::generate_folder_name("  Spaced  Out  "),
        "spaced-out"
    );
}

#[test]
fn test_generate_launch_script() {
    let config = WizardQemuConfig::default();
    let script = generate_launch_script_with_os(
        "Test VM",
        "test.qcow2",
        Some(Path::new("/tmp/test.iso")),
        false,
        &config,
        None,
        None,
    );

    // NixOS has no /bin/bash; the script must be directly executable there too.
    assert!(script.starts_with("#!/usr/bin/env bash\n"));
    assert!(script.contains("Test VM"));
    assert!(script.contains("test.qcow2"));
    assert!(script.contains("/tmp/test.iso"));
    assert!(script.contains("--install"));
    assert!(script.contains("--cdrom"));
    assert!(script.contains("--recovery"));
    assert!(script.contains("VM_CURATOR_WINDOW_SIZE"));
    assert!(script.contains("VM_CURATOR_VIDEO_ARGS=(-vga std)"));
    assert!(script.contains("\"${VM_CURATOR_VIDEO_ARGS[@]}\""));
}

#[test]
fn test_generate_video_args_setup_overrides_supported_vga() {
    let config = WizardQemuConfig {
        vga: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };
    let setup = generate_video_args_setup(&config);

    assert!(setup.contains("VM_CURATOR_VIDEO_DEVICE=virtio-vga"));
    assert!(setup.contains("VM_CURATOR_VIDEO_ARGS=(-vga virtio)"));
    assert!(
        setup.contains(
            "VM_CURATOR_VIDEO_ARGS=(-device \"${VM_CURATOR_VIDEO_DEVICE},xres=${VM_CURATOR_WIDTH},yres=${VM_CURATOR_HEIGHT}\")"
        ),
        "{setup}"
    );
}

#[test]
fn test_generate_video_args_setup_keeps_unsupported_vga_without_override_device() {
    let config = WizardQemuConfig {
        vga: "cirrus".to_string(),
        ..WizardQemuConfig::default()
    };
    let setup = generate_video_args_setup(&config);

    assert!(setup.contains("VM_CURATOR_VIDEO_DEVICE=\n"));
    assert!(setup.contains("VM_CURATOR_VIDEO_ARGS=(-vga cirrus)"));
}

#[test]
fn test_generate_video_args_setup_uses_gl_device_when_enabled() {
    let config = WizardQemuConfig {
        vga: "virtio".to_string(),
        graphics: crate::vm::graphics::Graphics::OpenGl,
        ..WizardQemuConfig::default()
    };
    let setup = generate_video_args_setup(&config);

    assert!(setup.contains("VM_CURATOR_VIDEO_DEVICE=virtio-vga-gl"));
    assert!(setup.contains("VM_CURATOR_VIDEO_ARGS=(-device virtio-vga-gl)"));
}

fn eval_video_args_setup(setup: &str, window_size: Option<&str>) -> Vec<String> {
    let script = format!("{setup}\nprintf '%s\\n' \"${{VM_CURATOR_VIDEO_ARGS[@]}}\"\n");
    let mut command = std::process::Command::new("bash");
    command.arg("-c").arg(script);
    if let Some(window_size) = window_size {
        command.env("VM_CURATOR_WINDOW_SIZE", window_size);
    } else {
        command.env_remove("VM_CURATOR_WINDOW_SIZE");
    }

    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn test_generate_video_args_setup_runtime_override_behavior() {
    let config = WizardQemuConfig {
        vga: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };
    let setup = generate_video_args_setup(&config);

    assert_eq!(
        eval_video_args_setup(&setup, Some("1600x900")),
        vec![
            "-device".to_string(),
            "virtio-vga,xres=1600,yres=900".to_string()
        ]
    );
    assert_eq!(
        eval_video_args_setup(&setup, Some("100x100")),
        vec!["-vga".to_string(), "virtio".to_string()]
    );
    assert_eq!(
        eval_video_args_setup(&setup, None),
        vec!["-vga".to_string(), "virtio".to_string()]
    );
}

#[test]
fn test_build_qemu_command_basic() {
    let config = WizardQemuConfig {
        emulator: "qemu-system-x86_64".to_string(),
        memory_mb: 2048,
        cpu_cores: 2,
        cpu_model: Some("host".to_string()),
        machine: Some("q35".to_string()),
        vga: "std".to_string(),
        audio: vec![],
        network_model: "e1000".to_string(),
        disk_interface: "ide".to_string(),
        enable_kvm: true,
        uefi: false,
        tpm: false,
        rtc_localtime: false,
        usb_tablet: true,
        display: "gtk".to_string(),
        graphics: Default::default(),
        profile_gl_device: None,
        profile_primary_device: None,
        network_backend: "user".to_string(),
        port_forwards: vec![],
        bridge_name: None,
        mac_address: None,
        extra_args: vec![],
        bios_path: None,
    };

    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);

    assert!(cmd.contains("qemu-system-x86_64"));
    assert!(cmd.contains("-enable-kvm"));
    assert!(cmd.contains("-m 2048M"));
    assert!(cmd.contains("-smp 2"));
    assert!(cmd.contains("\"${VM_CURATOR_VIDEO_ARGS[@]}\""));
    assert!(cmd.contains("-display gtk"));
    assert!(cmd.contains("-device e1000"));
    assert!(cmd.contains("-usb"));
    assert!(cmd.contains("-device usb-tablet"));
}

#[test]
fn test_build_qemu_command_with_cdrom() {
    let config = WizardQemuConfig::default();
    let cmd =
        build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::Iso(None), None, None);

    assert!(cmd.contains("-drive file=\"$ISO\",media=cdrom"));
    assert!(cmd.contains("-boot d"));
}

#[test]
fn test_build_qemu_command_uefi_normal_boot_prefers_disk() {
    let config = WizardQemuConfig {
        uefi: true,
        disk_interface: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };

    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);

    assert!(cmd.contains("-drive if=pflash,format=raw,file=\"$OVMF_VARS\""));
    assert!(cmd.contains("-global virtio-blk-pci.bootindex=0"));
    assert!(cmd.contains("-drive file=\"$DISK\",format=qcow2,if=virtio,index=0,media=disk"));
    assert!(cmd.contains("-boot strict=on"));
    assert!(!cmd.contains("-boot order=c,strict=on"));
}

#[test]
fn test_build_qemu_command_uefi_normal_boot_with_attached_floppy_prefers_disk() {
    let config = WizardQemuConfig {
        uefi: true,
        disk_interface: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };

    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        None,
        Some("\"$FLOPPY\""),
    );

    assert!(cmd.contains("-fda \"$FLOPPY\""));
    assert!(cmd.contains("-global virtio-blk-pci.bootindex=0"));
    assert!(cmd.contains("-boot strict=on"));
    assert!(!cmd.contains("-boot a"));
}

#[test]
fn test_build_qemu_command_uefi_explicit_floppy_boot_does_not_force_disk() {
    let config = WizardQemuConfig {
        uefi: true,
        disk_interface: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };

    let cmd = build_qemu_command_with_os_impl(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        None,
        Some("\"$2\""),
        true,
    );

    assert!(cmd.contains("-fda \"$2\""));
    assert!(cmd.contains("-boot a"));
    assert!(!cmd.contains("-global virtio-blk-pci.bootindex=0"));
    assert!(!cmd.contains("-boot strict=on"));
    assert!(!cmd.contains("-boot order=c,strict=on"));
}

#[test]
fn test_build_qemu_command_uefi_cdrom_still_prefers_cdrom() {
    let config = WizardQemuConfig {
        uefi: true,
        disk_interface: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };

    let cmd =
        build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::Iso(None), None, None);

    assert!(cmd.contains("-boot d"));
    assert!(!cmd.contains("-global virtio-blk-pci.bootindex=0"));
    assert!(!cmd.contains("-boot order=c,strict=on"));
    assert!(!cmd.contains("-boot strict=on"));
}

#[test]
fn test_generate_network_args_user_with_portfwd() {
    let forwards = vec![
        PortForward {
            protocol: PortProtocol::Tcp,
            host_port: 2222,
            guest_port: 22,
        },
        PortForward {
            protocol: PortProtocol::Tcp,
            host_port: 8080,
            guest_port: 80,
        },
    ];
    let args = generate_network_args("e1000", "user", None, &forwards, None);
    assert_eq!(args.len(), 2);
    assert!(args[0].contains("hostfwd=tcp::2222-:22"));
    assert!(args[0].contains("hostfwd=tcp::8080-:80"));
    assert!(args[1].contains("e1000,netdev=net0"));
}

#[test]
fn test_generate_network_args_passt() {
    let args = generate_network_args("virtio", "passt", None, &[], None);
    assert_eq!(args.len(), 2);
    assert!(args[0].contains("-netdev passt,id=net0"));
    assert!(args[1].contains("virtio-net-pci,netdev=net0"));
}

#[test]
fn test_generate_network_args_bridge() {
    let args = generate_network_args("e1000", "bridge", Some("virbr0"), &[], None);
    assert_eq!(args.len(), 2);
    assert!(args[0].contains("-netdev bridge,id=net0,br=virbr0"));
}

#[test]
fn test_generate_network_args_with_mac_bridge() {
    let args = generate_network_args(
        "e1000",
        "bridge",
        Some("virbr0"),
        &[],
        Some("52:54:00:de:ad:be"),
    );
    assert_eq!(args.len(), 2);
    assert!(
        args[1].contains("mac=52:54:00:de:ad:be"),
        "device line missing mac=: {}",
        args[1]
    );
}

#[test]
fn test_generate_network_args_with_mac_user() {
    let args = generate_network_args("virtio", "user", None, &[], Some("aa:bb:cc:dd:ee:ff"));
    assert!(args[1].contains("virtio-net-pci,netdev=net0,mac=aa:bb:cc:dd:ee:ff"));
}

#[test]
fn test_generate_network_args_invalid_mac_dropped() {
    // Invalid MAC strings must not be written into the script.
    let args = generate_network_args("e1000", "user", None, &[], Some("not-a-mac"));
    assert!(!args.iter().any(|a| a.contains("mac=")));
}

#[test]
fn test_generate_network_args_none() {
    let args = generate_network_args("none", "user", None, &[], None);
    assert!(args.is_empty());
}

#[test]
fn test_build_qemu_command_with_audio() {
    let config = WizardQemuConfig {
        audio: vec!["intel-hda".to_string(), "hda-duplex".to_string()],
        ..Default::default()
    };

    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);

    assert!(cmd.contains("-audiodev pa,id=audio0"));
    assert!(cmd.contains("-device intel-hda"));
    assert!(cmd.contains("-device hda-duplex,audiodev=audio0"));
}

#[test]
fn test_build_qemu_command_with_bios() {
    let config = WizardQemuConfig {
        emulator: "qemu-system-m68k".to_string(),
        memory_mb: 32,
        cpu_cores: 1,
        cpu_model: Some("m68040".to_string()),
        machine: Some("q800".to_string()),
        vga: "none".to_string(),
        audio: vec![],
        network_model: "none".to_string(),
        disk_interface: "scsi".to_string(),
        enable_kvm: false,
        graphics: Default::default(),
        profile_gl_device: None,
        profile_primary_device: None,
        uefi: false,
        tpm: false,
        rtc_localtime: false,
        usb_tablet: false,
        display: "gtk".to_string(),
        network_backend: "user".to_string(),
        port_forwards: vec![],
        bridge_name: None,
        mac_address: None,
        extra_args: vec![],
        bios_path: Some(PathBuf::from("MacROM.bin")),
    };

    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("mac-system7"),
        None,
    );
    assert!(
        cmd.contains("-bios \"$ROM\""),
        "Should contain -bios \"$ROM\", got:\n{}",
        cmd
    );
    assert!(
        cmd.contains("qemu-system-m68k"),
        "Should contain m68k emulator"
    );
}

#[test]
fn test_build_qemu_command_without_bios() {
    let config = WizardQemuConfig::default();
    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);
    assert!(
        !cmd.contains("-bios"),
        "Should NOT contain -bios when no bios_path"
    );
}

#[test]
fn test_build_qemu_command_with_raw_disk() {
    let config = WizardQemuConfig::default();
    let cmd = build_qemu_command_with_os(&config, "disk.raw", &InstallMedia::None, None, None);

    assert!(
        cmd.contains("-drive file=\"$DISK\",format=raw,if=ide,index=0,media=disk"),
        "Should use raw disk format, got:\n{}",
        cmd
    );
    assert!(
        !cmd.contains("format=qcow2,if=ide,index=0,media=disk"),
        "Should not hardcode qcow2 for raw disks, got:\n{}",
        cmd
    );
}

#[test]
fn test_generate_launch_script_with_raw_disk() {
    let config = WizardQemuConfig::default();
    let script =
        generate_launch_script_with_os("Raw VM", "raw-vm.raw", None, false, &config, None, None);

    assert!(script.contains("DISK=\"$VM_DIR/raw-vm.raw\""));
    assert!(script.contains("format=raw,if=ide,index=0,media=disk"));
}

#[test]
fn test_generate_launch_script_with_rom() {
    let config = WizardQemuConfig {
        emulator: "qemu-system-m68k".to_string(),
        bios_path: Some(PathBuf::from("MacROM.bin")),
        ..WizardQemuConfig::default()
    };

    let script = generate_launch_script_with_os(
        "Mac System 7",
        "mac-system7.qcow2",
        None,
        false,
        &config,
        Some("mac-system7"),
        None,
    );

    assert!(
        script.contains("ROM=\"$VM_DIR/MacROM.bin\""),
        "Script should contain ROM variable"
    );
    assert!(
        script.contains("-bios \"$ROM\""),
        "Script should contain -bios \"$ROM\""
    );
}

#[test]
fn test_build_qemu_command_with_recovery_image() {
    let config = WizardQemuConfig::default();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::RecoveryImage(None),
        None,
        None,
    );

    assert!(
        cmd.contains("format=dmg"),
        "Should contain format=dmg for recovery image"
    );
    assert!(
        cmd.contains("snapshot=on"),
        "Should use snapshot overlay for writability"
    );
    assert!(
        cmd.contains("if=ide,index=2"),
        "Should attach via IDE/AHCI at index 2"
    );
    assert!(
        !cmd.contains("-boot d"),
        "Should NOT contain -boot d for recovery images"
    );
    assert!(
        cmd.contains("\"$RECOVERY_IMG\""),
        "Should reference $RECOVERY_IMG variable"
    );
}

#[test]
fn test_build_qemu_command_with_recovery_image_custom_path() {
    let config = WizardQemuConfig::default();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::RecoveryImage(Some("\"$2\"")),
        None,
        None,
    );

    assert!(cmd.contains("format=dmg"), "Should contain format=dmg");
    assert!(cmd.contains("\"$2\""), "Should use custom path expression");
    assert!(!cmd.contains("-boot d"), "Should NOT contain -boot d");
}

#[test]
fn test_generate_launch_script_with_recovery_image() {
    let config = WizardQemuConfig::default();
    let script = generate_launch_script_with_os(
        "macOS Tahoe",
        "disk.qcow2",
        Some(Path::new("/tmp/BaseSystem.dmg")),
        true,
        &config,
        Some("macos-tahoe"),
        None,
    );

    assert!(
        script.contains("RECOVERY_IMG="),
        "Should use RECOVERY_IMG variable"
    );
    assert!(
        !script.contains("ISO="),
        "Should NOT contain ISO variable when recovery image"
    );
    assert!(
        script.contains("/tmp/BaseSystem.dmg"),
        "Should contain DMG path"
    );
    assert!(
        script.contains("--recovery"),
        "Should contain --recovery option"
    );
    assert!(
        script.contains("format=dmg"),
        "Install mode should use format=dmg"
    );
}

#[test]
fn test_generate_launch_script_iso_unchanged() {
    let config = WizardQemuConfig::default();
    let script = generate_launch_script_with_os(
        "Linux VM",
        "disk.qcow2",
        Some(Path::new("/tmp/linux.iso")),
        false,
        &config,
        None,
        None,
    );

    assert!(script.contains("ISO="), "Should use ISO variable");
    assert!(
        !script.contains("RECOVERY_IMG="),
        "Should NOT contain RECOVERY_IMG variable"
    );
    assert!(script.contains("--cdrom"), "Should contain --cdrom option");
    assert!(
        script.contains("--recovery"),
        "Should still contain --recovery option for flexibility"
    );
    assert!(
        script.contains("-boot d"),
        "Install mode should boot from CD-ROM"
    );
}

#[test]
fn test_generate_launch_script_uefi_with_floppy_keeps_normal_disk_boot() {
    let config = WizardQemuConfig {
        uefi: true,
        disk_interface: "virtio".to_string(),
        ..WizardQemuConfig::default()
    };
    let script = generate_launch_script_with_os(
        "Linux VM",
        "disk.qcow2",
        None,
        false,
        &config,
        None,
        Some(Path::new("/tmp/boot.img")),
    );

    assert!(script.contains("FLOPPY=/tmp/boot.img"));
    assert_eq!(
        script.matches("-global virtio-blk-pci.bootindex=0").count(),
        1
    );
    assert_eq!(script.matches("-boot strict=on").count(), 1);
    assert!(script.contains("-fda \"$FLOPPY\""));
    assert!(script.contains("-boot a"));
}

fn existing_disk_state(
    source: PathBuf,
    action: DiskAction,
    folder_name: &str,
) -> CreateWizardState {
    CreateWizardState {
        vm_name: format!("{folder_name} display"),
        folder_name: folder_name.to_string(),
        disk_source: crate::wizard_types::WizardDiskSource::ExistingImage,
        existing_disk_path: Some(source),
        existing_disk_action: action,
        ..CreateWizardState::default()
    }
}

#[test]
fn test_create_vm_requires_existing_disk_path() -> Result<()> {
    let library = tempfile::tempdir()?;
    let state = CreateWizardState {
        vm_name: "Missing disk".to_string(),
        folder_name: "missing-disk".to_string(),
        disk_source: crate::wizard_types::WizardDiskSource::ExistingImage,
        existing_disk_path: None,
        ..CreateWizardState::default()
    };

    let err = create_vm(library.path(), &state).expect_err("missing disk path should fail");

    assert_eq!(err.to_string(), "No existing disk selected");
    assert!(!library.path().join("missing-disk").exists());
    Ok(())
}

#[test]
fn test_create_vm_rejects_missing_existing_disk_file() -> Result<()> {
    let library = tempfile::tempdir()?;
    let missing_disk = library.path().join("missing.raw");
    let state = existing_disk_state(missing_disk.clone(), DiskAction::Copy, "missing-file");

    let err = create_vm(library.path(), &state).expect_err("missing disk file should fail");

    assert!(
        err.to_string().contains(&format!(
            "Selected disk does not exist: {}",
            missing_disk.display()
        )),
        "unexpected error: {err}"
    );
    assert!(!library.path().join("missing-file").exists());
    Ok(())
}

#[test]
fn test_create_vm_copies_existing_raw_disk() -> Result<()> {
    let library = tempfile::tempdir()?;
    let source = library.path().join("source.raw");
    let disk_bytes = b"raw disk fixture";
    std::fs::write(&source, disk_bytes)?;

    let state = existing_disk_state(source.clone(), DiskAction::Copy, "copy-vm");
    let created = create_vm(library.path(), &state)?;

    assert_eq!(
        created.disk_image,
        library.path().join("copy-vm").join("copy-vm.raw")
    );
    assert_eq!(std::fs::read(&created.disk_image)?, disk_bytes);
    assert_eq!(std::fs::read(&source)?, disk_bytes);

    let script = std::fs::read_to_string(&created.launch_script)?;
    assert!(script.contains("DISK=\"$VM_DIR/copy-vm.raw\""));
    assert!(script.contains("format=raw,if=ide,index=0,media=disk"));
    Ok(())
}

#[test]
fn test_create_vm_treats_existing_img_disk_as_raw() -> Result<()> {
    let library = tempfile::tempdir()?;
    let source = library.path().join("source.img");
    let disk_bytes = b"img raw disk fixture";
    std::fs::write(&source, disk_bytes)?;

    let state = existing_disk_state(source.clone(), DiskAction::Copy, "img-vm");
    let created = create_vm(library.path(), &state)?;

    assert_eq!(
        created.disk_image,
        library.path().join("img-vm").join("img-vm.raw")
    );
    assert_eq!(std::fs::read(&created.disk_image)?, disk_bytes);
    assert_eq!(std::fs::read(&source)?, disk_bytes);

    let script = std::fs::read_to_string(&created.launch_script)?;
    assert!(script.contains("DISK=\"$VM_DIR/img-vm.raw\""));
    assert!(script.contains("format=raw,if=ide,index=0,media=disk"));
    Ok(())
}

#[test]
fn test_create_vm_moves_existing_raw_disk() -> Result<()> {
    let library = tempfile::tempdir()?;
    let source = library.path().join("source.raw");
    let disk_bytes = b"raw disk fixture to move";
    std::fs::write(&source, disk_bytes)?;

    let state = existing_disk_state(source.clone(), DiskAction::Move, "move-vm");
    let created = create_vm(library.path(), &state)?;

    assert_eq!(
        created.disk_image,
        library.path().join("move-vm").join("move-vm.raw")
    );
    assert_eq!(std::fs::read(&created.disk_image)?, disk_bytes);
    assert!(!source.exists());

    let script = std::fs::read_to_string(&created.launch_script)?;
    assert!(script.contains("DISK=\"$VM_DIR/move-vm.raw\""));
    assert!(script.contains("format=raw,if=ide,index=0,media=disk"));
    Ok(())
}

// === macOS-specific tests ===

/// Helper to create an Intel macOS UEFI config (like Big Sur+)
fn macos_uefi_config() -> WizardQemuConfig {
    WizardQemuConfig {
        emulator: "qemu-system-x86_64".to_string(),
        memory_mb: 8192,
        cpu_cores: 4,
        cpu_model: Some("Penryn,kvm=on,vendor=GenuineIntel,+invtsc,vmware-cpuid-freq=on,+ssse3,+sse4.2,+popcnt,+avx,+aes,+xsave,+xsaveopt,check".to_string()),
        machine: Some("q35".to_string()),
        vga: "none".to_string(),
        audio: vec!["intel-hda".to_string(), "hda-duplex".to_string()],
        network_model: "vmxnet3".to_string(),
        disk_interface: "ide".to_string(),
        enable_kvm: true,
        graphics: Default::default(),
        profile_gl_device: None,
            profile_primary_device: None,
        uefi: true,
        tpm: false,
        rtc_localtime: false,
        usb_tablet: true,
        display: "spice-app".to_string(),
        network_backend: "passt".to_string(),
        port_forwards: vec![],
        bridge_name: None,
        mac_address: None,
        extra_args: vec!["-device vmware-svga,vgamem_mb=256".to_string()],
        bios_path: Some(PathBuf::from("OpenCore.qcow2")),
    }
}

/// Helper to create an Intel macOS non-UEFI config (like Leopard)
fn macos_non_uefi_config() -> WizardQemuConfig {
    WizardQemuConfig {
        emulator: "qemu-system-x86_64".to_string(),
        memory_mb: 2048,
        cpu_cores: 2,
        cpu_model: Some("Penryn,kvm=on,vendor=GenuineIntel".to_string()),
        machine: Some("q35".to_string()),
        vga: "none".to_string(),
        audio: vec!["intel-hda".to_string(), "hda-duplex".to_string()],
        network_model: "vmxnet3".to_string(),
        disk_interface: "ide".to_string(),
        enable_kvm: true,
        graphics: Default::default(),
        profile_gl_device: None,
        profile_primary_device: None,
        uefi: false,
        tpm: false,
        rtc_localtime: false,
        usb_tablet: true,
        display: "spice-app".to_string(),
        network_backend: "passt".to_string(),
        port_forwards: vec![],
        bridge_name: None,
        mac_address: None,
        extra_args: vec!["-device vmware-svga,vgamem_mb=256".to_string()],
        bios_path: None,
    }
}

#[test]
fn test_macos_includes_smc_and_smbios() {
    let config = macos_non_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("mac-osx-leopard"),
        None,
    );

    assert!(
        cmd.contains("isa-applesmc,osk="),
        "Should contain Apple SMC device with quoted value"
    );
    assert!(
        cmd.contains("-smbios type=2"),
        "Should contain SMBIOS type=2"
    );
}

#[test]
fn test_macos_uefi_uses_ahci() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("macos-sonoma"),
        None,
    );

    assert!(
        cmd.contains("ich9-ahci,id=sata"),
        "Should have explicit AHCI controller"
    );
    assert!(cmd.contains("bus=sata."), "Should use sata bus addressing");
    // Should NOT use the old if=ide,index=0 style
    assert!(
        !cmd.contains("if=ide,index=0"),
        "Should NOT use legacy if=ide,index=0 for macOS UEFI"
    );
}

#[test]
fn test_macos_uefi_with_opencore() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("macos-sonoma"),
        None,
    );

    // OpenCore as sata.0
    assert!(
        cmd.contains("file=\"$ROM\",format=qcow2,if=none,id=oc"),
        "Should have OpenCore drive"
    );
    assert!(
        cmd.contains("drive=oc,bus=sata.0"),
        "OpenCore should be on sata.0"
    );
    // Main disk as sata.1
    assert!(
        cmd.contains("drive=maindisk,bus=sata.1"),
        "Main disk should be on sata.1"
    );
    // Should NOT have -bios "$ROM" (OpenCore is an AHCI drive, not a BIOS)
    assert!(
        !cmd.contains("-bios \"$ROM\""),
        "Should NOT use -bios for macOS UEFI with OpenCore"
    );
}

#[test]
fn test_macos_recovery_image_qcow2_on_ahci() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::RecoveryImage(None),
        Some("macos-sonoma"),
        None,
    );

    // Recovery image on AHCI bus (no format= so QEMU auto-detects DMG vs qcow2)
    assert!(
        cmd.contains("if=none,id=recovery"),
        "Recovery should be on AHCI bus"
    );
    assert!(
        !cmd.contains("format=qcow2,if=none,id=recovery"),
        "Recovery should NOT hardcode format (auto-detect)"
    );
    assert!(
        cmd.contains("bus=sata.2"),
        "Recovery should be on sata.2 (after OpenCore on sata.0 and disk on sata.1)"
    );
    assert!(
        !cmd.contains("-boot d"),
        "Should NOT boot from recovery directly (OpenCore handles it)"
    );
}

#[test]
fn test_macos_spice_audio() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("macos-sonoma"),
        None,
    );

    assert!(
        cmd.contains("-audiodev spice,id=audio0"),
        "Should use spice audio backend with spice-app display"
    );
    assert!(
        !cmd.contains("-audiodev pa,id=audio0"),
        "Should NOT use pa audio with spice-app display"
    );
}

#[test]
fn test_spice_app_emits_agent_channel() {
    // spice-app display should add the full SPICE guest-agent channel for clipboard.
    let config = WizardQemuConfig {
        display: "spice-app".to_string(),
        ..WizardQemuConfig::default()
    };
    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);

    for arg in SPICE_AGENT_ARGS {
        assert!(
            cmd.contains(arg),
            "spice-app command should contain agent arg `{}`",
            arg
        );
    }
}

#[test]
fn test_non_spice_display_has_no_agent_channel() {
    let config = WizardQemuConfig {
        display: "gtk".to_string(),
        ..WizardQemuConfig::default()
    };
    let cmd = build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);

    for arg in SPICE_AGENT_ARGS {
        assert!(
            !cmd.contains(arg),
            "gtk command should NOT contain agent arg `{}`",
            arg
        );
    }
}

#[test]
fn accelerated_library_config_uses_compatible_video_and_display() {
    use crate::vm::graphics::{Change, Graphics};
    for mode in [
        Graphics::OpenGl,
        Graphics::Off.changed(Change::Blobs),
        Graphics::Off.changed(Change::Venus),
    ] {
        for (requested, expected) in [
            ("gtk", "gtk"),
            ("sdl", "sdl"),
            ("none", "sdl"),
            ("spice-app", "sdl"),
        ] {
            let config = WizardQemuConfig {
                display: requested.to_owned(),
                graphics: mode,
                ..Default::default()
            };
            assert_eq!(config.vga, "std");
            let script = generate_launch_script_with_os(
                "Test",
                "disk.qcow2",
                None,
                false,
                &config,
                None,
                None,
            );
            assert!(script.contains(&format!("-display {expected},gl=on")));
            assert!(!script.contains("-audiodev spice"));
            for arg in SPICE_AGENT_ARGS {
                assert!(!script.contains(arg));
            }
            let setup = generate_video_args_setup(&config);
            assert_eq!(
                eval_video_args_setup(&setup, None),
                ["-device", &mode.device()]
            );
            assert_eq!(
                eval_video_args_setup(&setup, Some("1024x768"))[1],
                format!("{},xres=1024,yres=768", mode.device())
            );
            assert_eq!(crate::vm::graphics::inspect(&script).unwrap(), mode);
        }
    }
}

#[test]
fn test_set_spice_agent_args_add_remove_roundtrip() {
    let original = "#!/bin/bash\nqemu-system-x86_64 \\\n        -m 2048 \\\n        -display gtk \\\n        -qmp unix:sock,server=on,wait=off\n";

    // Enabling inserts the three channel lines right after -display.
    let enabled = set_spice_agent_args(original, true);
    for arg in SPICE_AGENT_ARGS {
        assert!(enabled.contains(arg), "enabled script contains `{}`", arg);
    }
    let display_idx = enabled.find("-display gtk").unwrap();
    let agent_idx = enabled.find(SPICE_AGENT_ARGS[0]).unwrap();
    assert!(
        agent_idx > display_idx,
        "agent args inserted after -display"
    );

    // Enabling again must not duplicate.
    let enabled_twice = set_spice_agent_args(&enabled, true);
    assert_eq!(
        enabled_twice.matches(SPICE_AGENT_ARGS[0]).count(),
        1,
        "no duplicate agent args on repeated enable"
    );

    // Disabling removes them and restores the original byte-for-byte.
    let disabled = set_spice_agent_args(&enabled_twice, false);
    assert_eq!(disabled, original, "round-trip restores original script");
}

#[test]
fn test_macos_usb_kbd() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("macos-sonoma"),
        None,
    );

    assert!(
        cmd.contains("-device usb-kbd"),
        "Should include USB keyboard for macOS"
    );
    assert!(
        cmd.contains("-device usb-tablet"),
        "Should also include USB tablet"
    );
}

#[test]
fn test_ppc_macos_no_smc() {
    let config = WizardQemuConfig {
        emulator: "qemu-system-ppc".to_string(),
        machine: Some("mac99".to_string()),
        vga: "std".to_string(),
        audio: vec!["screamer".to_string()],
        network_model: "sungem".to_string(),
        disk_interface: "ide".to_string(),
        enable_kvm: false,
        uefi: false,
        usb_tablet: false,
        display: "gtk".to_string(),
        network_backend: "user".to_string(),
        ..Default::default()
    };

    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("mac-osx-tiger"),
        None,
    );

    assert!(
        !cmd.contains("applesmc"),
        "PPC macOS should NOT have Apple SMC"
    );
    assert!(
        !cmd.contains("-smbios type=2"),
        "PPC macOS should NOT have SMBIOS type=2"
    );
    assert!(
        !cmd.contains("usb-kbd"),
        "PPC macOS should NOT have USB keyboard"
    );
}

#[test]
fn test_non_macos_unchanged() {
    // Linux VM should not get any macOS-specific args
    let config = WizardQemuConfig::default();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("ubuntu-24-04"),
        None,
    );

    assert!(
        !cmd.contains("applesmc"),
        "Linux VM should NOT have Apple SMC"
    );
    assert!(
        !cmd.contains("-smbios type=2"),
        "Linux VM should NOT have SMBIOS type=2"
    );
    assert!(
        !cmd.contains("usb-kbd"),
        "Linux VM should NOT have USB keyboard"
    );
    assert!(
        !cmd.contains("ich9-ahci"),
        "Linux VM should NOT have explicit AHCI controller"
    );
    // Default config includes audio, so pa backend should be used (not spice)
    assert!(
        cmd.contains("-audiodev pa,id=audio0"),
        "Linux VM should use pa audio backend"
    );
    assert!(
        !cmd.contains("-audiodev spice"),
        "Linux VM should NOT use spice audio backend"
    );
}

#[test]
fn test_macos_uefi_iso_no_boot_d() {
    let config = macos_uefi_config();
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::Iso(None),
        Some("macos-sonoma"),
        None,
    );

    // macOS UEFI should attach ISO on AHCI bus and NOT add -boot d
    assert!(
        cmd.contains("bus=sata.3"),
        "ISO should be on sata.3 (after OpenCore.0, disk.1, skipping .2 for recovery)"
    );
    assert!(
        !cmd.contains("-boot d"),
        "macOS UEFI should NOT use -boot d (OpenCore handles boot)"
    );
}

#[test]
fn test_macos_opencore_bootloader_check_in_script() {
    let config = macos_uefi_config();
    let script = generate_launch_script_with_os(
        "macOS Sonoma",
        "disk.qcow2",
        None,
        false,
        &config,
        Some("macos-sonoma"),
        None,
    );

    assert!(
        script.contains("Verify OpenCore bootloader exists"),
        "Script should verify OpenCore exists"
    );
    assert!(
        script.contains("kholia/OSX-KVM"),
        "Script should mention OSX-KVM download source"
    );
}

#[test]
fn test_macos_non_uefi_uses_bios() {
    // Leopard-era macOS: non-UEFI Intel, with a bios_path should use -bios "$ROM"
    let mut config = macos_non_uefi_config();
    config.bios_path = Some(PathBuf::from("some-rom.bin"));
    let cmd = build_qemu_command_with_os(
        &config,
        "disk.qcow2",
        &InstallMedia::None,
        Some("mac-osx-leopard"),
        None,
    );

    assert!(
        cmd.contains("-bios \"$ROM\""),
        "Non-UEFI macOS with bios_path should use -bios"
    );
    assert!(
        !cmd.contains("ich9-ahci"),
        "Non-UEFI macOS should NOT use explicit AHCI controller"
    );
}

// ---------------------------------------------------------------------------
// update_network_in_script — regression coverage for issue #38
// ---------------------------------------------------------------------------

struct TestVmDir(PathBuf);
impl TestVmDir {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "vm-curator-test-{}-{}-{}",
            name,
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestVmDir(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TestVmDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Fixture: a launch.sh whose five case branches each contain a realistic
/// QEMU command with user-mode networking surrounded by other args (vga,
/// display, audio before; usb after). Mirrors the actual order produced by
/// `build_qemu_command_with_os`.
fn fixture_launch_sh_five_branch_user_net() -> String {
    let qemu_block = "        qemu-system-x86_64 \\\n        \
        -enable-kvm \\\n        \
        -m 2048M \\\n        \
        -drive file=\"$DISK\",format=qcow2,if=virtio,index=0,media=disk \\\n        \
        -vga virtio \\\n        \
        -display sdl \\\n        \
        -audiodev pa,id=audio0 \\\n        \
        -device intel-hda \\\n        \
        -netdev user,id=net0 \\\n        \
        -device virtio-net-pci,netdev=net0 \\\n        \
        -usb \\\n        \
        -device usb-tablet";
    format!(
        "#!/bin/bash\n\
         DISK=\"disk.qcow2\"\n\
         case \"$1\" in\n    \
             --install)\n{qemu}\n        ;;\n    \
             --cdrom)\n{qemu}\n        ;;\n    \
             --recovery)\n{qemu}\n        ;;\n    \
             --floppy)\n{qemu}\n        ;;\n    \
             \"\")\n{qemu}\n        ;;\n\
         esac\n",
        qemu = qemu_block,
    )
}

#[test]
fn test_update_network_in_script_inserts_into_all_branches() {
    // Regression for issue #38: switching to a bridged backend with a pinned
    // MAC must rewrite the network args in every case branch, not just the
    // first one (--install).
    let vm = TestVmDir::new("issue38-bridge");
    std::fs::write(
        vm.path().join("launch.sh"),
        fixture_launch_sh_five_branch_user_net(),
    )
    .unwrap();

    update_network_in_script(
        vm.path(),
        "virtio",
        "bridge",
        Some("nm-bridge"),
        &[],
        Some("52:54:00:12:34:56"),
    )
    .unwrap();

    let updated = std::fs::read_to_string(vm.path().join("launch.sh")).unwrap();

    let netdev_count = updated
        .matches("-netdev bridge,id=net0,br=nm-bridge")
        .count();
    assert_eq!(
        netdev_count, 5,
        "expected -netdev in all 5 case branches, got {netdev_count}\n---\n{updated}"
    );

    let device_count = updated
        .matches("-device virtio-net-pci,netdev=net0,mac=52:54:00:12:34:56")
        .count();
    assert_eq!(
        device_count, 5,
        "expected -device with MAC in all 5 case branches, got {device_count}\n---\n{updated}"
    );

    // No stray remnants of the original user-mode backend.
    assert!(
        !updated.contains("-netdev user,id=net0"),
        "old user-mode -netdev not stripped:\n{updated}"
    );

    // Non-network args surrounding the network block must survive the rewrite.
    assert_eq!(
        updated.matches("-usb").count(),
        5,
        "trailing -usb arg must survive in all 5 branches:\n{updated}"
    );
    assert_eq!(
        updated.matches("-device usb-tablet").count(),
        5,
        "trailing -device usb-tablet must survive in all 5 branches:\n{updated}"
    );
    assert_eq!(
        updated.matches("-device intel-hda").count(),
        5,
        "preceding -device intel-hda must survive in all 5 branches:\n{updated}"
    );
}

#[test]
fn test_update_network_in_script_strips_when_model_none() {
    // Setting model = "none" must remove all -netdev / -device <nic> lines and
    // leave each branch's qemu command syntactically valid (no dangling
    // backslash-continuations that would swallow `;;`).
    let vm = TestVmDir::new("issue38-none");
    std::fs::write(
        vm.path().join("launch.sh"),
        fixture_launch_sh_five_branch_user_net(),
    )
    .unwrap();

    update_network_in_script(vm.path(), "none", "user", None, &[], None).unwrap();

    let updated = std::fs::read_to_string(vm.path().join("launch.sh")).unwrap();
    assert_eq!(
        updated.matches("-netdev").count(),
        0,
        "no -netdev lines should remain:\n{updated}"
    );
    assert_eq!(
        updated.matches("virtio-net-pci").count(),
        0,
        "no -device virtio-net-pci lines should remain:\n{updated}"
    );

    // Every line that immediately precedes a `;;` terminator must end without
    // a trailing backslash, otherwise bash would parse `;;` as a continuation.
    let lines: Vec<&str> = updated.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == ";;" && i > 0 {
            let prev = lines[i - 1].trim_end();
            assert!(
                !prev.ends_with('\\'),
                "branch terminator `;;` preceded by backslash-continuation at line {i}: {prev:?}\n---\n{updated}",
            );
        }
    }
}

#[test]
fn test_update_network_in_script_originally_no_network_falls_back() {
    // When the source script has no network args at all, the function should
    // still emit replacement args via its end-of-file fallback. This pins the
    // pre-existing fallback path so the fix above doesn't accidentally break
    // it.
    let vm = TestVmDir::new("issue38-fallback");
    let stripped = fixture_launch_sh_five_branch_user_net()
        .lines()
        .filter(|l| !l.contains("-netdev") && !l.contains("virtio-net-pci"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(vm.path().join("launch.sh"), stripped).unwrap();

    update_network_in_script(vm.path(), "virtio", "bridge", Some("qemubr0"), &[], None).unwrap();

    let updated = std::fs::read_to_string(vm.path().join("launch.sh")).unwrap();
    assert!(
        updated.contains("-netdev bridge,id=net0,br=qemubr0"),
        "fallback should still inject -netdev:\n{updated}"
    );
    assert!(
        updated.contains("-device virtio-net-pci,netdev=net0"),
        "fallback should still inject -device:\n{updated}"
    );
}

// ---------------------------------------------------------------------------
// OVMF firmware pair selection (issue #42)
// ---------------------------------------------------------------------------

/// Every pair in a firmware table must be self-consistent: a `qcow2` format
/// implies `.qcow2` CODE/VARS files, and `raw` implies non-qcow2 files. A
/// mismatch here would emit a `-drive format=` flag that disagrees with the
/// actual firmware image.
fn assert_pairs_consistent(table: &[(&str, &str, &str)]) {
    for (code, vars, format) in table {
        match *format {
            "qcow2" => {
                assert!(
                    code.ends_with(".qcow2") && vars.ends_with(".qcow2"),
                    "qcow2 pair must use .qcow2 files: {code} / {vars}"
                );
            }
            "raw" => {
                assert!(
                    !code.ends_with(".qcow2") && !vars.ends_with(".qcow2"),
                    "raw pair must not use .qcow2 files: {code} / {vars}"
                );
            }
            other => panic!("unexpected firmware format {other:?} for {code}"),
        }
    }
}

#[test]
fn test_ovmf_pair_tables_are_format_consistent() {
    assert_pairs_consistent(OVMF_SECBOOT_PAIRS);
    assert_pairs_consistent(OVMF_PAIRS);
}

/// The Fedora Secure Boot 4M firmware (the fix for issue #42) must be preferred
/// over the 2M variant, otherwise Windows 11 fails to detect TPM 2.0.
#[test]
fn test_fedora_4m_secboot_preferred_over_2m() {
    let pos = |needle: &str| {
        OVMF_SECBOOT_PAIRS
            .iter()
            .position(|(code, _, _)| *code == needle)
            .unwrap_or_else(|| panic!("{needle} missing from OVMF_SECBOOT_PAIRS"))
    };
    let qcow2_4m = pos("/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.qcow2");
    let raw_4m = pos("/usr/share/edk2/ovmf/OVMF_CODE_4M.secboot.fd");
    let raw_2m = pos("/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd");
    assert!(
        qcow2_4m < raw_2m && raw_4m < raw_2m,
        "Fedora 4M secboot firmware must precede the 2M variant"
    );
}

#[test]
fn test_default_ovmf_firmware_is_raw() {
    let fw = default_ovmf_firmware();
    assert_eq!(fw.format, "raw");
    assert!(fw.code.ends_with(".fd"));
    assert!(fw.vars_template.ends_with(".fd"));
}

#[test]
fn test_ovmf_vars_setup_makes_copy_writable() {
    // `cp` preserves the template's mode; a template on a read-only store
    // (NixOS /nix/store, 0444) would otherwise yield a copy QEMU can't open
    // read-write. The block must self-heal existing copies too, not only
    // freshly created ones.
    for secboot in [false, true] {
        let setup = generate_ovmf_vars_setup(secboot);
        assert!(setup.contains(r#"if [[ -f "$OVMF_VARS" && ! -w "$OVMF_VARS" ]]; then"#));
        assert!(setup.contains(r#"    chmod u+w "$OVMF_VARS""#));
        // The chmod must come after the copy so it applies to a fresh copy.
        let cp = setup
            .find(r#"cp "$OVMF_VARS_TEMPLATE" "$OVMF_VARS""#)
            .unwrap();
        let chmod = setup.find(r#"chmod u+w "$OVMF_VARS""#).unwrap();
        assert!(cp < chmod);
    }
}

#[test]
fn test_ovmf_dir_pair_tables_are_format_consistent() {
    assert_pairs_consistent(OVMF_DIR_PAIRS);
    assert_pairs_consistent(OVMF_DIR_SECBOOT_PAIRS);
}

/// Create empty stand-in firmware files in `dir`.
fn touch_all(dir: &Path, names: &[&str]) {
    for name in names {
        std::fs::write(dir.join(name), b"").unwrap();
    }
}

#[test]
fn test_find_ovmf_in_dir_finds_qemu_bundled_edk2_pair() {
    // What `qemu-system-x86_64 -L help` points at on a libvirt-free NixOS
    // host: QEMU's own edk2 images, no OVMF_* names at all.
    let dir = tempfile::tempdir().unwrap();
    touch_all(
        dir.path(),
        &[
            "edk2-x86_64-code.fd",
            "edk2-x86_64-secure-code.fd",
            "edk2-i386-vars.fd",
        ],
    );

    let fw = find_ovmf_in_dir(dir.path(), false).expect("edk2 pair");
    assert!(fw.code.ends_with("/edk2-x86_64-code.fd"));
    assert!(fw.vars_template.ends_with("/edk2-i386-vars.fd"));
    assert_eq!(fw.format, "raw");

    let secure = find_ovmf_in_dir(dir.path(), true).expect("edk2 secure pair");
    assert!(secure.code.ends_with("/edk2-x86_64-secure-code.fd"));
    assert!(secure.vars_template.ends_with("/edk2-i386-vars.fd"));
}

#[test]
fn test_find_ovmf_in_dir_prefers_ovmf_names_over_edk2_names() {
    let dir = tempfile::tempdir().unwrap();
    touch_all(
        dir.path(),
        &[
            "OVMF_CODE.fd",
            "OVMF_VARS.fd",
            "edk2-x86_64-code.fd",
            "edk2-i386-vars.fd",
        ],
    );
    let fw = find_ovmf_in_dir(dir.path(), false).unwrap();
    assert!(fw.code.ends_with("/OVMF_CODE.fd"));
    assert!(fw.vars_template.ends_with("/OVMF_VARS.fd"));
}

#[test]
fn test_find_ovmf_in_dir_requires_both_halves() {
    // CODE without its VARS template must not be selected: a mismatched or
    // missing VARS is exactly the failure mode pair selection exists to avoid.
    let dir = tempfile::tempdir().unwrap();
    touch_all(dir.path(), &["OVMF_CODE.fd", "edk2-x86_64-code.fd"]);
    assert!(find_ovmf_in_dir(dir.path(), false).is_none());
    assert!(find_ovmf_in_dir(dir.path(), true).is_none());
    assert!(find_ovmf_in_dir(Path::new("/nonexistent/vm-curator-ovmf"), false).is_none());
}

#[test]
fn test_select_ovmf_override_dir_wins_and_skips_qemu_probe() {
    let dir = tempfile::tempdir().unwrap();
    touch_all(dir.path(), &["OVMF_CODE.fd", "OVMF_VARS.fd"]);

    let fw = select_ovmf_firmware(Some(dir.path()), false, || {
        panic!("QEMU data dirs must not be probed when the override matches")
    })
    .unwrap();
    assert_eq!(fw.code, dir.path().join("OVMF_CODE.fd").to_string_lossy());
    assert_eq!(
        fw.vars_template,
        dir.path().join("OVMF_VARS.fd").to_string_lossy()
    );
}

#[test]
fn test_select_ovmf_falls_back_to_qemu_dirs_when_override_is_empty() {
    // An override directory with nothing usable must not block detection.
    let empty = tempfile::tempdir().unwrap();
    let qemu_dir = tempfile::tempdir().unwrap();
    touch_all(
        qemu_dir.path(),
        &["edk2-x86_64-code.fd", "edk2-i386-vars.fd"],
    );

    let qemu_path = qemu_dir.path().to_path_buf();
    let fw = select_ovmf_firmware(Some(empty.path()), false, move || vec![qemu_path]);

    // On a host with distro OVMF installed the well-known tables win first;
    // that is correct behaviour, so only pin the QEMU-dir result otherwise.
    if first_existing_pair(OVMF_PAIRS).is_none() {
        let fw = fw.expect("QEMU data dir pair");
        assert!(fw
            .code
            .starts_with(&qemu_dir.path().to_string_lossy().to_string()));
        assert!(fw.code.ends_with("/edk2-x86_64-code.fd"));
    } else {
        assert!(fw.is_some());
    }
}

#[test]
fn test_select_ovmf_returns_none_when_nothing_found() {
    if first_existing_pair(OVMF_PAIRS).is_some() {
        // Distro firmware present on this host; the "nothing" case can't be
        // constructed without touching the filesystem outside a tempdir.
        return;
    }
    assert!(select_ovmf_firmware(None, false, Vec::new).is_none());
    assert!(select_ovmf_firmware(None, true, Vec::new).is_none());
}

/// Exercises the real `-L help` probe when QEMU is installed on the host
/// (a no-op on hosts without QEMU, e.g. CI).
#[test]
fn test_qemu_data_dirs_are_existing_directories() {
    let dirs = qemu_data_dirs();
    assert!(dirs.iter().all(|d| d.is_dir()), "{dirs:?}");
    if dirs
        .iter()
        .any(|d| d.join("edk2-x86_64-code.fd").is_file() && d.join("edk2-i386-vars.fd").is_file())
    {
        let fw = dirs
            .iter()
            .find_map(|d| find_ovmf_in_dir(d, false))
            .expect("QEMU ships an edk2 pair here");
        assert!(Path::new(&fw.code).is_file());
        assert!(Path::new(&fw.vars_template).is_file());
    }
}

#[test]
fn test_is_block_device_dev_prefix() {
    assert!(is_block_device(Path::new("/dev/nvme0n1")));
    assert!(is_block_device(Path::new(
        "/dev/disk/by-id/ata-WDC_WD40EZRZ_WD-WCC7K1234567"
    )));
    assert!(!is_block_device(Path::new("/home/user/vms/disk.qcow2")));
}

#[test]
fn test_handle_existing_disk_refuses_block_device() {
    let tmp = std::env::temp_dir().join("vm-curator-test-blockdev-guard");
    let _ = fs::create_dir_all(&tmp);
    let err = handle_existing_disk(
        &tmp,
        "test.raw",
        Path::new("/dev/nvme0n1"),
        &DiskAction::Copy,
    )
    .unwrap_err();
    assert!(err.to_string().contains("block device"));
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn test_generate_launch_script_physical_disk() {
    let config = WizardQemuConfig::default();
    let device = Path::new("/dev/disk/by-id/nvme-Samsung_SSD_990_PRO_1TB_S6B0NS0W123456");
    let script = generate_launch_script_with_os(
        "Physical VM",
        crate::vm::create::DiskTarget::PhysicalDevice(device),
        None,
        false,
        &config,
        None,
        None,
    );

    // $DISK points at the device, not a file in the VM dir
    assert!(script.contains("DISK=/dev/disk/by-id/nvme-Samsung_SSD_990_PRO_1TB_S6B0NS0W123456"));
    assert!(!script.contains("DISK=\"$VM_DIR/"));

    // Warning comment and preflight guards
    assert!(script.contains("WARNING: $DISK is a raw physical disk"));
    assert!(script.contains("if [[ ! -b \"$DISK\" ]]"));
    assert!(script.contains("no read/write access to $DISK"));
    assert!(script.contains("mounted partitions"));

    // Raw virtio-blk with bootindex on the normal-boot command
    assert!(script.contains("-drive file=\"$DISK\",format=raw,if=none,id=sysdisk,cache=none"));
    assert!(script.contains("-device virtio-blk-pci,drive=sysdisk,bootindex=0"));

    // Install-mode command must NOT carry the disk bootindex (ISO boots first)
    let install_section = script
        .split("--install)")
        .nth(1)
        .and_then(|s| s.split(";;").next())
        .unwrap();
    assert!(install_section.contains("-device virtio-blk-pci,drive=sysdisk"));
    assert!(!install_section.contains("bootindex=0"));
    assert!(install_section.contains("-boot d"));

    // No qcow2/img file references for the system disk
    assert!(!script.contains("format=qcow2,if="));
}

#[test]
fn test_create_vm_physical_disk_does_not_create_image() -> Result<()> {
    let library = tempfile::tempdir()?;
    let state = CreateWizardState {
        vm_name: "Physical".to_string(),
        folder_name: "physical".to_string(),
        disk_source: crate::wizard_types::WizardDiskSource::PhysicalDevice,
        physical_disk: Some(crate::hardware::block::BlockDevice {
            name: "null".to_string(),
            // /dev/null exists everywhere; good enough for the exists() check
            dev_path: PathBuf::from("/dev/null"),
            by_id_path: None,
            model: "Test Device".to_string(),
            vendor: None,
            size_bytes: 1_000_000_000,
            removable: false,
            rotational: false,
            bus: crate::hardware::block::BlockBus::Nvme,
            exclusion: None,
        }),
        ..CreateWizardState::default()
    };

    let created = create_vm(library.path(), &state)?;

    // No disk image created in the VM directory
    let vm_dir = library.path().join("physical");
    assert!(!vm_dir.join("physical.qcow2").exists());
    assert!(!vm_dir.join("physical.raw").exists());
    assert_eq!(created.disk_image, PathBuf::from("/dev/null"));

    let script = std::fs::read_to_string(created.launch_script)?;
    assert!(script.contains("DISK=/dev/null"));
    assert!(script.contains("format=raw,if=none,id=sysdisk"));
    Ok(())
}

#[test]
fn test_create_vm_physical_disk_requires_selection() -> Result<()> {
    let library = tempfile::tempdir()?;
    let state = CreateWizardState {
        vm_name: "Physical".to_string(),
        folder_name: "physical-missing".to_string(),
        disk_source: crate::wizard_types::WizardDiskSource::PhysicalDevice,
        physical_disk: None,
        ..CreateWizardState::default()
    };

    let err = create_vm(library.path(), &state).expect_err("missing device should fail");
    assert_eq!(err.to_string(), "No physical disk selected");
    assert!(!library.path().join("physical-missing").exists());
    Ok(())
}

#[test]
fn test_generate_launch_script_sets_window_name_from_vm_dir() {
    // #96: every QEMU invocation carries `-name "$VM_NAME"`, and VM_NAME is
    // derived from the script's directory so it follows a moved/renamed VM.
    let config = WizardQemuConfig::default();
    let script = generate_launch_script_with_os(
        "Tiny11Pro",
        "disk.qcow2",
        Some(std::path::Path::new("/isos/tiny11.iso")),
        false,
        &config,
        None,
        None,
    );
    assert!(script.contains("VM_NAME=\"$(basename \"$VM_DIR\")\"\n"));
    let invocations = script
        .lines()
        .filter(|l| l.trim_start().starts_with("qemu-system-"))
        .count();
    let names = script.matches("-name \"$VM_NAME\"").count();
    assert!(invocations >= 3, "expected several boot-mode invocations");
    assert_eq!(names, invocations, "one -name per invocation");
}

#[test]
fn venus_wizard_and_management_round_trip_with_window_size() {
    use crate::vm::graphics::{current, edit, Change, Graphics};
    let mut config = WizardQemuConfig {
        vga: "std".into(),
        display: "gtk".into(),
        ..Default::default()
    };
    config.change_graphics(Change::Venus);
    assert_eq!(config.vga, "virtio");
    assert_eq!(config.display, "gtk");
    let command =
        build_qemu_command_with_os(&config, "disk.qcow2", &InstallMedia::None, None, None);
    assert!(command.contains("-display gtk,gl=on"));
    let setup = generate_video_args_setup(&config);
    assert_eq!(current(&setup), config.graphics);
    let device = "virtio-vga-gl,hostmem=8G,blob=on,venus=on";
    assert_eq!(eval_video_args_setup(&setup, None), ["-device", device]);
    assert_eq!(
        eval_video_args_setup(&setup, Some("1920x1080"))[1],
        format!("{device},xres=1920,yres=1080")
    );

    let script = format!("{setup}if false; then\nqemu-system-x86_64 \"${{VM_CURATOR_VIDEO_ARGS[@]}}\" -display gtk,gl=on\nfi\n");
    let (resized, mode) = edit(&script, Change::Resize(-1)).unwrap();
    assert_eq!(current(&resized), mode);
    assert_eq!(
        eval_video_args_setup(&resized, Some("1280x720"))[1],
        "virtio-vga-gl,hostmem=4G,blob=on,venus=on,xres=1280,yres=720"
    );
    let (blobs, _) = edit(&resized, Change::Venus).unwrap();
    assert_eq!(
        eval_video_args_setup(&blobs, None)[1],
        "virtio-vga-gl,hostmem=4G,blob=on"
    );
    let (gl, _) = edit(&blobs, Change::Blobs).unwrap();
    assert_eq!(current(&gl), Graphics::OpenGl);
    assert!(!gl.contains("hostmem="));
    let (off, _) = edit(&gl, Change::OpenGl).unwrap();
    assert!(!off.contains("gl=on"));
    assert_eq!(eval_video_args_setup(&off, None), ["-vga", "virtio"]);
    assert_eq!(
        eval_video_args_setup(&off, Some("1280x720"))[1],
        "virtio-vga,xres=1280,yres=720"
    );
    let (enabled, _) = edit(&off, Change::Venus).unwrap();
    assert_eq!(eval_video_args_setup(&enabled, None)[1], device);
    assert!(enabled.contains("-display gtk,gl=on"));
}

#[test]
fn profile_video_is_normalized_once_and_can_be_disabled() {
    use crate::vm::graphics::{inspect, Change};
    let device = "virtio-vga-gl,hostmem=4G,blob=on,venus=on";
    for extra_args in [
        vec![
            format!("-device {device}"),
            "-display gtk,grab-on-hover=on,gl=es".into(),
        ],
        vec![
            "-device".into(),
            device.into(),
            "-display".into(),
            "gtk,grab-on-hover=on,gl=es".into(),
        ],
        vec![format!(
            "-device '{device}' -display gtk,grab-on-hover=on,gl=es"
        )],
    ] {
        let profile = crate::metadata::QemuProfile {
            vga: "none".into(),
            extra_args,
            ..Default::default()
        };
        let mut cfg = WizardQemuConfig::from_profile(&profile);
        assert!(cfg.graphics.venus());
        assert_eq!(cfg.graphics.hostmem(), Some("4G"));
        assert!(cfg.extra_args.is_empty());
        let script =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert_eq!(inspect(&script).unwrap(), cfg.graphics);
        assert_eq!(script.matches(device).count(), 2); // Default and size override only.
        let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
        assert_eq!(cmd.matches("-display ").count(), 1);
        assert!(cmd.contains("-display gtk,gl=es,grab-on-hover=on"));
        assert!(!cmd.contains("-device virtio-vga-gl"));
        cfg.change_graphics(Change::OpenGl);
        let off =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert!(
            !off.contains("venus=") && !off.contains("gl=es") && !off.contains("virtio-vga-gl")
        );
        assert!(off.contains("-display gtk,grab-on-hover=on"));
    }
}

#[test]
fn accelerated_profile_replaces_only_the_secondary_video_arguments() {
    use crate::vm::graphics::Change;
    let profile = crate::metadata::QemuProfile {
        vga: "none".into(),
        extra_args: vec![
            "-device vmware-svga,vgamem_mb=256".into(),
            "-device usb-kbd".into(),
        ],
        ..Default::default()
    };
    let mut cfg = WizardQemuConfig::from_profile(&profile);
    cfg.change_graphics(Change::Venus);
    let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
    assert!(!cmd.contains("vmware-svga"));
    assert!(cmd.contains("-device usb-kbd"));
    assert!(generate_video_args_setup(&cfg).contains("venus=on"));
    cfg.change_graphics(Change::OpenGl);
    let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
    assert!(cmd.contains("-device vmware-svga,vgamem_mb=256"));
    assert_eq!(
        eval_video_args_setup(&generate_video_args_setup(&cfg), None),
        ["-vga", "none"]
    );
}

#[test]
fn library_keeps_gtk_options_and_existing_gl_mode() {
    use crate::vm::graphics::{Change, Graphics};
    for (display, expected) in [
        ("gtk,grab-on-hover=on", "gtk,gl=on,grab-on-hover=on"),
        ("gtk,gl=core,zoom-to-fit=on", "gtk,gl=core,zoom-to-fit=on"),
        ("sdl,gl=off,show-cursor=on", "sdl,gl=on,show-cursor=on"),
    ] {
        let cfg = WizardQemuConfig {
            display: display.into(),
            graphics: Graphics::Off.changed(Change::Venus),
            ..Default::default()
        };
        let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
        assert!(cmd.contains(&format!("-display {expected} ")), "{cmd}");
    }
}

#[test]
fn custom_venus_device_survives_profile_import_and_resize() {
    use crate::vm::graphics::Change;
    let device = "virtio-vga-gl,hostmem=1G,blob=on,venus=on,id=gpu0";
    let mut cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
        vga: "none".into(),
        extra_args: vec![
            format!("-device {device} -display gtk,gl=on"),
            "-device usb-kbd".into(),
        ],
        ..Default::default()
    });
    assert!(cfg.graphics.venus());
    assert_eq!(cfg.graphics.hostmem(), Some("1G"));
    let setup = generate_video_args_setup(&cfg);
    assert_eq!(eval_video_args_setup(&setup, None), ["-device", device]);
    assert_eq!(
        eval_video_args_setup(&setup, Some("1600x900"))[1],
        format!("{device},xres=1600,yres=900")
    );
    let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
    assert!(cmd.contains("-device usb-kbd"));
    assert!(!cmd.contains("virtio-vga-gl"));
    assert_eq!(cmd.matches("-display gtk,gl=on").count(), 1);

    cfg.change_graphics(Change::Resize(1));
    let resized = cfg.graphics_device();
    assert!(resized.contains("hostmem=2G") && resized.contains("venus=on"));
    assert_eq!(resized.matches("id=gpu0").count(), 1);
    cfg.change_graphics(Change::Venus);
    assert!(cfg.graphics_device().contains("id=gpu0"));
    assert!(!cfg.graphics_device().contains("venus="));
    cfg.change_graphics(Change::OpenGl);
    assert!(!generate_video_args_setup(&cfg).contains("virtio-vga-gl"));
    assert!(!cfg.display.contains("gl="));
}

#[test]
fn custom_gl_device_does_not_require_a_separate_gl_display_argument() {
    for device in [
        "virtio-vga-gl,id=gpu0",
        "virtio-vga-gl,blob=on",
        "virtio-vga-gl,hostmem=1G",
        "virtio-vga-gl,hostmem=1G,blob=off",
        "virtio-vga-gl,hostmem=1024M,blob=on,venus=on",
        "virtio-gpu-gl-pci,id=gpu1",
        "virtio-gpu-gl-pci,id=gpu1,xres=1280,yres=800",
    ] {
        let cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
            vga: "none".into(),
            display: "sdl".into(),
            extra_args: vec!["-device".into(), device.into()],
            ..Default::default()
        });
        assert!(cfg.graphics.enabled());
        assert_eq!(cfg.graphics.venus(), device.contains("venus=on"));
        let setup = generate_video_args_setup(&cfg);
        let mut expected = if device.starts_with("virtio-gpu-gl") {
            vec!["-vga", "none", "-device", device]
        } else {
            vec!["-device", device]
        };
        assert_eq!(eval_video_args_setup(&setup, None), expected);
        let resized = format!("{device},xres=1600,yres=900");
        if !device.contains("xres=") {
            *expected.last_mut().unwrap() = &resized;
        }
        assert_eq!(eval_video_args_setup(&setup, Some("1600x900")), expected);
        let cmd = build_qemu_command_with_os(&cfg, "disk.qcow2", &InstallMedia::None, None, None);
        assert!(cmd.contains("-display sdl,gl=on"));
        assert!(!cmd.contains(device));
    }
}

#[test]
fn display_gl_does_not_replace_the_guest_adapter() {
    use crate::vm::graphics::Change;
    for device in [
        "vmware-svga,vgamem_mb=256",
        "virtio-vga,id=gpu0,xres=1280,yres=800",
    ] {
        for display_in_args in [true, false] {
            let mut profile = crate::metadata::QemuProfile {
                vga: "none".into(),
                display: "sdl,gl=on".into(),
                extra_args: vec![format!("-device {device}"), "-device usb-kbd".into()],
                ..Default::default()
            };
            if display_in_args {
                profile.display = "gtk".into();
                profile.extra_args.push("-display sdl,gl=on".into());
            }
            let mut cfg = WizardQemuConfig::from_profile(&profile);
            let command = |cfg: &WizardQemuConfig| {
                build_qemu_command_with_os(cfg, "disk.qcow2", &InstallMedia::None, None, None)
            };
            assert!(!cfg.graphics.enabled());
            assert_eq!(
                eval_video_args_setup(&generate_video_args_setup(&cfg), None),
                ["-vga", "none"]
            );
            let original = command(&cfg);
            assert_eq!(original.matches(device).count(), 1);
            assert_eq!(original.matches("-display sdl,gl=on").count(), 1);
            cfg.change_graphics(Change::Venus);
            assert!(cfg.graphics.venus());
            assert!(!command(&cfg).contains(device));
            assert!(command(&cfg).contains("usb-kbd"));
            cfg.change_graphics(Change::OpenGl);
            assert_eq!(cfg.vga, "none");
            assert_eq!(command(&cfg).matches(device).count(), 1);
        }
    }
}

#[test]
fn imported_window_survives_venus_toggles_until_explicit_resize() {
    use crate::vm::graphics::{edit, inspect, Change};
    for (size, venus) in [
        ("16G", "on"),
        ("1G", "off"),
        ("128M", "false"),
        ("32G", "true"),
    ] {
        let device = format!("virtio-vga-gl,hostmem={size},blob=on,venus={venus}");
        let profile = crate::metadata::QemuProfile {
            vga: "none".into(),
            extra_args: vec![format!("-device {device}")],
            ..Default::default()
        };
        let mut cfg = WizardQemuConfig::from_profile(&profile);
        let enabled = matches!(venus, "on" | "true");
        assert_eq!(cfg.graphics.venus(), enabled);
        assert_eq!(cfg.graphics.hostmem(), Some(size));
        let script =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert_eq!(inspect(&script).unwrap(), cfg.graphics);
        let (updated, next) = edit(&script, Change::Venus).unwrap();
        cfg.change_graphics(Change::Venus);
        assert_eq!(cfg.graphics, next);
        assert_eq!(inspect(&updated).unwrap(), next);
        assert_eq!(next.venus(), !enabled);
        assert_eq!(next.hostmem(), Some(size));
        assert!(cfg.graphics_device().contains(&format!("hostmem={size}")));
        cfg.change_graphics(Change::Venus);
        assert_eq!(cfg.graphics_device(), device);
        if size == "16G" {
            assert_eq!(
                cfg.graphics.changed(Change::Resize(-1)).hostmem(),
                Some("8G")
            );
            assert_eq!(
                cfg.graphics.changed(Change::Resize(1)).hostmem(),
                Some("256M")
            );
        }
    }
}

#[test]
fn imported_gl_options_can_enable_venus_without_losing_the_window() {
    use crate::vm::graphics::{edit, inspect, Change};
    for (options, blobs, size) in [
        ("blob=on", true, None),
        ("hostmem=1G,blob=off", false, Some("1G")),
        ("hostmem=2G", false, Some("2G")),
    ] {
        let device = format!("virtio-vga-gl,{options}");
        let mut cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
            display: "gtk".into(),
            extra_args: vec![format!("-device {device}")],
            ..Default::default()
        });
        assert!(cfg.graphics.enabled());
        assert_eq!(cfg.graphics.blobs(), blobs);
        assert_eq!(cfg.graphics.hostmem(), size);
        assert_eq!(cfg.graphics_device(), device);
        let script =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert_eq!(inspect(&script).unwrap(), cfg.graphics);
        assert!(script.contains("-display gtk,gl=on"));
        cfg.change_graphics(Change::Venus);
        let (updated, mode) = edit(&script, Change::Venus).unwrap();
        assert_eq!(inspect(&updated).unwrap(), mode);
        assert_eq!(mode, cfg.graphics);
        assert!(mode.venus() && mode.blobs());
        assert_eq!(mode.hostmem(), size.or(Some("8G")));
    }
}

#[test]
fn profile_secondary_gpu_survives_primary_graphics_changes() {
    use crate::vm::graphics::Change;
    let second = "virtio-gpu-pci,id=gpu1,xres=1024,yres=768";
    for (primary, vga) in [
        ("virtio-gpu-gl-pci,id=gpu0", "none"),
        ("virtio-vga-gl,id=gpu0", "none"),
        ("virtio-vga,id=gpu0", "none"),
        ("", "std"),
    ] {
        for reverse in [false, true] {
            let mut extra_args = vec![format!("-device {second}"), "-device usb-kbd".to_owned()];
            if !primary.is_empty() {
                extra_args.insert(if reverse { 2 } else { 0 }, format!("-device {primary}"));
            }
            let mut cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
                vga: vga.into(),
                display: "sdl".into(),
                extra_args,
                ..Default::default()
            });
            let check = |cfg: &WizardQemuConfig| {
                let cmd =
                    build_qemu_command_with_os(cfg, "disk.qcow2", &InstallMedia::None, None, None);
                assert_eq!(cmd.matches(second).count(), 1, "{cmd}");
                assert_eq!(cmd.matches("usb-kbd").count(), 1);
                if cfg.graphics.enabled() {
                    assert!(!cmd.contains("gpu0"));
                    let setup = generate_video_args_setup(cfg);
                    for size in [None, Some("1600x900")] {
                        let args = eval_video_args_setup(&setup, size);
                        assert_eq!(args.iter().filter(|s| *s == "-device").count(), 1);
                        if primary.contains("-gl") {
                            assert!(args.last().unwrap().contains("id=gpu0"));
                        }
                    }
                } else if primary == "virtio-vga,id=gpu0" {
                    assert!(cmd.contains(primary));
                }
            };
            check(&cfg);
            for change in [
                Change::Venus,
                Change::Resize(-1),
                Change::OpenGl,
                Change::Venus,
            ] {
                cfg.change_graphics(change);
                check(&cfg);
            }
        }
    }
}

#[test]
fn zero_and_hex_windows_preserve_profile_gl_and_toggle_correctly() {
    use crate::vm::graphics::{edit, inspect, Change, Graphics};
    for (options, size, venus) in [
        ("hostmem=0", None, false),
        ("hostmem=0x0,blob=on", None, false),
        ("hostmem=0x40000000,blob=on,venus=on", Some("1G"), true),
        ("hostmem=0X100000000,blob=on", Some("4G"), false),
    ] {
        let device = format!("virtio-vga-gl,{options}");
        let mut cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
            vga: "none".into(),
            display: "sdl".into(),
            extra_args: vec![format!("-device {device}")],
            ..Default::default()
        });
        assert!(cfg.graphics.enabled());
        assert_eq!(cfg.graphics.hostmem(), size);
        assert_eq!(cfg.graphics.venus(), venus);
        assert_eq!(cfg.graphics_device(), device);
        let script =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert!(script.contains("-display sdl,gl=on"));
        assert_eq!(inspect(&script).unwrap(), cfg.graphics);
        cfg.change_graphics(Change::Venus);
        let (updated, mode) = edit(&script, Change::Venus).unwrap();
        assert_eq!(inspect(&updated).unwrap(), cfg.graphics);
        assert_eq!(mode.hostmem(), size.or(Some("8G")));
        assert_eq!(mode.venus(), !venus);
    }
    for invalid in [
        "0,hostmem=1G",
        "0,blob=on,venus=on",
        "0xC0000000",
        "0x10000000000000000",
    ] {
        assert!(Graphics::parse_device(&format!("virtio-vga-gl,hostmem={invalid}")).is_none());
    }
}

#[test]
fn non_vga_renderer_preserves_explicit_vga_during_toggles_and_resize() {
    use crate::vm::graphics::{change_display, Change};
    for vga in ["std", "qxl", "none"] {
        let mut cfg = WizardQemuConfig::from_profile(&crate::metadata::QemuProfile {
            vga: vga.into(),
            display: "gtk".into(),
            extra_args: vec!["-device virtio-gpu-gl-pci,id=secondary,stats=off".into()],
            ..Default::default()
        });
        for step in [
            None,
            Some(Change::Venus),
            Some(Change::OpenGl),
            Some(Change::OpenGl),
        ] {
            if let Some(change) = step {
                cfg.change_graphics(change);
            }
            let setup = generate_video_args_setup(&cfg);
            for size in [None, Some("1600x900")] {
                let args = eval_video_args_setup(&setup, size);
                assert_eq!(&args[..3], ["-vga", vga, "-device"]);
                assert_eq!(args.len(), 4);
                let device = &args[3];
                assert!(device.contains("id=secondary"));
                assert_eq!(device.contains("xres=1600,yres=900"), size.is_some());
                assert_eq!(device.contains("stats=off"), cfg.graphics.enabled());
                assert_eq!(device.contains("venus=on"), cfg.graphics.venus());
                assert!(device.starts_with(if cfg.graphics.enabled() {
                    "virtio-gpu-gl-pci,"
                } else {
                    "virtio-gpu-pci,"
                }));
            }
            let script =
                generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
            assert_eq!(
                script.contains("-display gtk,gl=on"),
                cfg.graphics.enabled()
            );
            assert_eq!(
                change_display(&script, "sdl").unwrap(),
                script.replace("-display gtk", "-display sdl")
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Script-injection hardening
// ---------------------------------------------------------------------------

#[test]
fn test_dq_escape_neutralises_shell_metacharacters() {
    assert_eq!(dq_escape("Windows 11 (test)"), "Windows 11 (test)");
    assert_eq!(dq_escape("a\"; rm -rf ~; \""), "a\\\"; rm -rf ~; \\\"");
    assert_eq!(dq_escape("$(id) `id` $HOME"), "\\$(id) \\`id\\` \\$HOME");
    assert_eq!(dq_escape("two\nlines"), "twolines");
}

#[test]
fn test_validators() {
    assert!(is_valid_emulator("qemu-system-x86_64"));
    assert!(is_valid_emulator("/usr/bin/qemu-system-aarch64"));
    assert!(!is_valid_emulator("qemu-system-x86_64; id"));
    assert!(!is_valid_emulator("/tmp/evil"));
    assert!(!is_valid_emulator("qemu-system-"));

    assert!(is_valid_bridge_name("br0"));
    assert!(is_valid_bridge_name("vmc-lab"));
    assert!(!is_valid_bridge_name("br0,helper=/tmp/evil"));
    assert!(!is_valid_bridge_name("averyveryverylongname"));
    assert!(!is_valid_bridge_name(""));

    assert!(validate_component_name("windows-11").is_ok());
    assert!(validate_component_name("größe_2.0").is_ok());
    for bad in [
        "", ".", "..", "../x", "a/b", "/abs", "-rf", ".hidden", "a b", "a,b", "a$b", "a\nb",
    ] {
        assert!(
            validate_component_name(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }

    assert_eq!(qemu_opt_escape("/a,b/c"), "/a,,b/c");
}

/// A hostile name or config (e.g. from an imported libvirt file) must not be
/// able to run commands or add QEMU options when the script is launched.
#[test]
fn test_generated_script_resists_injection() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("pwned");
    let payload = format!("touch {}", marker.display());

    let config = WizardQemuConfig {
        emulator: format!("qemu-system-x86_64; {payload}"),
        machine: Some(format!("q35 $({payload})")),
        vga: format!("std\n{payload}"),
        display: format!("gtk`{payload}`"),
        disk_interface: format!("ide\"; {payload}; \""),
        network_model: "e1000,romfile=/etc/shadow".to_string(),
        network_backend: "bridge".to_string(),
        bridge_name: Some("br0,helper=/tmp/evil".to_string()),
        ..WizardQemuConfig::default()
    };
    let name = format!("evil\"; {payload}; echo \"\n$({payload}) `{payload}`");
    let script =
        generate_launch_script_with_os(&name, "disk.qcow2", None, false, &config, None, None);

    assert!(
        !script.contains("helper="),
        "bridge helper injected:\n{script}"
    );
    assert!(
        !script.contains("romfile="),
        "device option injected:\n{script}"
    );
    // The payload may only survive as inert text: in the header comment, or
    // backslash-escaped inside the double-quoted "Booting ..." echo.
    for line in script.lines().filter(|l| l.contains(&payload)) {
        let t = line.trim_start();
        assert!(
            t.starts_with('#') || t.starts_with("echo \"Booting "),
            "payload reached live syntax: {line}"
        );
    }

    // Run the default branch for real, with a stub emulator first on PATH.
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let stub = bin.join("qemu-system-x86_64");
    std::fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.path().join("launch.sh");
    std::fs::write(&path, &script).unwrap();
    let old_path = std::env::var("PATH").unwrap_or_default();
    let output = std::process::Command::new("bash")
        .arg(&path)
        .current_dir(dir.path())
        .env("PATH", format!("{}:{old_path}", bin.display()))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!marker.exists(), "injected command ran:\n{script}");
}

#[test]
fn test_create_vm_directory_rejects_traversal() {
    let lib = tempfile::tempdir().unwrap();
    assert!(create_vm_directory(lib.path(), "../escape").is_err());
    assert!(create_vm_directory(lib.path(), "/tmp/abs-escape").is_err());
    assert!(create_vm_directory(lib.path(), "ok-name").is_ok());
}

/// The allowlist must not alter any built-in profile: every shipped value
/// has to pass through `sanitize_qemu_config` unchanged.
#[test]
fn test_sanitize_leaves_every_builtin_profile_untouched() {
    let store = crate::metadata::QemuProfileStore::load_embedded();
    let profiles = store.list_all();
    assert!(profiles.len() > 100);
    for (id, profile) in profiles {
        let config = WizardQemuConfig::from_profile(profile);
        let clean = sanitize_qemu_config(&config);
        assert_eq!(clean.emulator, config.emulator, "{id}: emulator");
        assert_eq!(clean.machine, config.machine, "{id}: machine");
        assert_eq!(clean.cpu_model, config.cpu_model, "{id}: cpu_model");
        assert_eq!(clean.vga, config.vga, "{id}: vga");
        assert_eq!(clean.display, config.display, "{id}: display");
        assert_eq!(
            clean.disk_interface, config.disk_interface,
            "{id}: disk_interface"
        );
        assert_eq!(
            clean.network_model, config.network_model,
            "{id}: network_model"
        );
        assert_eq!(
            clean.network_backend, config.network_backend,
            "{id}: network_backend"
        );
        assert_eq!(clean.audio, config.audio, "{id}: audio");
    }
}
