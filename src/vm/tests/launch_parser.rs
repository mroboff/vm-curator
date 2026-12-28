use super::*;

#[test]
fn test_extract_memory() {
    assert_eq!(extract_memory("-m 512"), Some(512));
    assert_eq!(extract_memory("-m 2G"), Some(2048));
    assert_eq!(extract_memory("qemu -m 1024 -cpu host"), Some(1024));

    // A bare value is MiB (QEMU's default unit), and an explicit M suffix
    // must not be mistaken for GiB. DOS/retro profiles use 8/16/32M.
    assert_eq!(extract_memory("-m 16"), Some(16));
    assert_eq!(extract_memory("-m 16M"), Some(16));
    assert_eq!(extract_memory("-m 32m"), Some(32));
    assert_eq!(extract_memory("-m 512M"), Some(512));
    assert_eq!(extract_memory("-m 4G"), Some(4096));
    assert_eq!(extract_memory("-m 1024K"), Some(1));
}

#[test]
fn test_extract_emulator() {
    assert_eq!(
        extract_emulator("#!/bin/bash\nqemu-system-i386 -m 512"),
        Some(QemuEmulator::I386)
    );
    assert_eq!(
        extract_emulator("qemu-system-ppc -M mac99"),
        Some(QemuEmulator::Ppc)
    );
}

#[test]
fn test_extract_vga() {
    assert_eq!(extract_vga("-vga cirrus -m 512"), Some(VgaType::Cirrus));
    assert_eq!(extract_vga("-vga virtio"), Some(VgaType::Virtio));
    assert_eq!(
        extract_vga("VM_CURATOR_VIDEO_ARGS=(-vga std)"),
        Some(VgaType::Std)
    );
    assert_eq!(
        extract_vga("VM_CURATOR_VIDEO_ARGS=(-device virtio-vga-gl)"),
        Some(VgaType::Virtio)
    );
    assert_eq!(
        extract_vga("VM_CURATOR_VIDEO_ARGS=(-device 'virtio-vga-gl,hostmem=16G,blob=on,venus=on')"),
        Some(VgaType::Virtio)
    );
    assert_eq!(extract_vga("-device qxl-vga,id=video0"), Some(VgaType::Qxl));
    assert_eq!(extract_vga("-device VGA"), Some(VgaType::Std));
}

#[test]
fn test_parse_hostfwd_segment() {
    let pf = parse_hostfwd_segment("tcp::2222-:22").unwrap();
    assert_eq!(pf.protocol, PortProtocol::Tcp);
    assert_eq!(pf.host_port, 2222);
    assert_eq!(pf.guest_port, 22);

    let pf = parse_hostfwd_segment("udp::5353-:5353").unwrap();
    assert_eq!(pf.protocol, PortProtocol::Udp);
    assert_eq!(pf.host_port, 5353);
    assert_eq!(pf.guest_port, 5353);

    // With address
    let pf = parse_hostfwd_segment("tcp:127.0.0.1:8080-:80").unwrap();
    assert_eq!(pf.protocol, PortProtocol::Tcp);
    assert_eq!(pf.host_port, 8080);
    assert_eq!(pf.guest_port, 80);
}

#[test]
fn test_extract_port_forwards() {
    let line = "-netdev user,id=net0,hostfwd=tcp::2222-:22,hostfwd=tcp::8080-:80";
    let forwards = extract_port_forwards(line);
    assert_eq!(forwards.len(), 2);
    assert_eq!(forwards[0].host_port, 2222);
    assert_eq!(forwards[0].guest_port, 22);
    assert_eq!(forwards[1].host_port, 8080);
    assert_eq!(forwards[1].guest_port, 80);
}

#[test]
fn test_extract_network_passt() {
    let content =
        "qemu-system-x86_64 \\\n  -netdev passt,id=net0 \\\n  -device virtio-net-pci,netdev=net0";
    let config = extract_network(content).unwrap();
    assert_eq!(config.backend, NetworkBackend::Passt);
}

#[test]
fn test_extract_network_bridge() {
    let content =
        "qemu-system-x86_64 \\\n  -netdev bridge,id=net0,br=virbr0 \\\n  -device e1000,netdev=net0";
    let config = extract_network(content).unwrap();
    assert_eq!(config.backend, NetworkBackend::Bridge("virbr0".to_string()));
    assert_eq!(config.bridge, Some("virbr0".to_string()));
}

#[test]
fn test_extract_network_user_with_portfwd() {
    let content = "qemu-system-x86_64 \\\n  -netdev user,id=net0,hostfwd=tcp::2222-:22 \\\n  -device e1000,netdev=net0";
    let config = extract_network(content).unwrap();
    assert_eq!(config.backend, NetworkBackend::User);
    assert_eq!(config.port_forwards.len(), 1);
    assert_eq!(config.port_forwards[0].host_port, 2222);
    assert_eq!(config.port_forwards[0].guest_port, 22);
}

#[test]
fn test_extract_network_mac_on_device() {
    let content = "qemu-system-x86_64 \\\n  -netdev bridge,id=net0,br=virbr0 \\\n  -device virtio-net-pci,netdev=net0,mac=52:54:00:de:ad:be";
    let config = extract_network(content).unwrap();
    assert_eq!(config.mac_address, Some("52:54:00:de:ad:be".to_string()));
}

#[test]
fn test_extract_network_mac_uppercase_normalized() {
    let content = "qemu-system-x86_64 \\\n  -netdev user,id=net0 \\\n  -device e1000,netdev=net0,mac=AA:BB:CC:DD:EE:FF";
    let config = extract_network(content).unwrap();
    assert_eq!(config.mac_address, Some("aa:bb:cc:dd:ee:ff".to_string()));
}

#[test]
fn test_extract_network_no_mac() {
    let content = "qemu-system-x86_64 \\\n  -netdev user,id=net0 \\\n  -device e1000,netdev=net0";
    let config = extract_network(content).unwrap();
    assert_eq!(config.mac_address, None);
}

#[test]
fn test_extract_bios_path_with_variable() {
    let vm_dir = Path::new("/home/user/vms/mac-system7");
    let content = r#"VM_DIR="$(dirname "$(readlink -f "$0")")"
ROM="$VM_DIR/MacROM.bin"
qemu-system-m68k \
    -bios "$ROM" \
    -m 32M
"#;
    let result = extract_bios_path(content, vm_dir);
    assert!(result.is_some(), "Should extract bios path");
    let path = result.unwrap();
    assert!(
        path.to_string_lossy().contains("MacROM.bin"),
        "Path should contain MacROM.bin, got: {}",
        path.display()
    );
}

#[test]
fn test_extract_bios_path_direct() {
    let vm_dir = Path::new("/home/user/vms/test");
    let content = "qemu-system-m68k -bios /path/to/rom.bin -m 8M";
    let result = extract_bios_path(content, vm_dir);
    assert!(result.is_some());
    assert_eq!(result.unwrap(), PathBuf::from("/path/to/rom.bin"));
}

#[test]
fn test_extract_bios_path_ovmf_filtered() {
    let vm_dir = Path::new("/home/user/vms/test");
    let content = "qemu-system-x86_64 -bios /usr/share/OVMF/OVMF_CODE.fd -m 2048M";
    let result = extract_bios_path(content, vm_dir);
    assert!(result.is_none(), "OVMF paths should be filtered out");
}

#[test]
fn test_extract_bios_path_efi_filtered() {
    let vm_dir = Path::new("/home/user/vms/test");
    let content = "qemu-system-x86_64 -bios /usr/share/efi/firmware.fd -m 2048M";
    let result = extract_bios_path(content, vm_dir);
    assert!(result.is_none(), "EFI paths should be filtered out");
}

#[test]
fn test_extract_bios_path_not_present() {
    let vm_dir = Path::new("/home/user/vms/test");
    let content = "qemu-system-x86_64 -m 2048M -enable-kvm";
    let result = extract_bios_path(content, vm_dir);
    assert!(result.is_none(), "Should return None when no -bios arg");
}

#[test]
fn test_parse_launch_script_with_bios() {
    let vm_dir = Path::new("/home/user/vms/mac-system7");
    let script_path = vm_dir.join("launch.sh");
    let content = r#"#!/bin/bash
VM_DIR="$(dirname "$(readlink -f "$0")")"
DISK="$VM_DIR/mac-system7.qcow2"
ROM="$VM_DIR/MacROM.bin"

qemu-system-m68k \
    -M q800 \
    -bios "$ROM" \
    -m 32M \
    -drive file="$DISK",format=qcow2,if=scsi
"#;
    let config = parse_launch_script(&script_path, content).unwrap();
    assert!(config.bios_path.is_some(), "Should have bios_path");
    assert!(
        config
            .bios_path
            .as_ref()
            .unwrap()
            .to_string_lossy()
            .contains("MacROM.bin"),
        "bios_path should contain MacROM.bin"
    );
    // Should NOT trigger UEFI detection
    assert!(!config.uefi, "Bios ROM should not trigger UEFI");
}

#[test]
fn test_disk_roles_pflash_and_cdrom_excluded() {
    // Fedora-style regression: qcow2 OVMF firmware must not count as the
    // VM's snapshot-capable primary disk.
    let vm_dir = Path::new("/home/user/vms/win11-physical");
    let script_path = vm_dir.join("launch.sh");
    let content = r#"#!/bin/bash
VM_DIR="$(dirname "$(readlink -f "$0")")"
DISK="/dev/disk/by-id/nvme-Samsung_SSD_990_PRO_1TB_S6B0NS0W123456"
ISO="$VM_DIR/win11.iso"

qemu-system-x86_64 \
    -m 8192 \
    -drive if=pflash,format=qcow2,readonly=on,file=/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2 \
    -drive if=pflash,format=qcow2,file="$VM_DIR/OVMF_VARS.qcow2" \
    -drive file="$DISK",format=raw,if=virtio,index=0,media=disk \
    -drive file="$ISO",media=cdrom
"#;
    let config = parse_launch_script(&script_path, content).unwrap();

    let roles: Vec<DiskRole> = config.disks.iter().map(|d| d.role).collect();
    assert_eq!(
        roles,
        vec![
            DiskRole::Firmware,
            DiskRole::Firmware,
            DiskRole::System,
            DiskRole::Media
        ]
    );

    // qcow2 firmware must not make a raw-disk VM look snapshotable
    assert!(!config.supports_snapshots());

    // primary disk is the physical system disk, never the pflash firmware
    let primary = config.primary_disk().unwrap();
    assert_eq!(
        primary.path,
        PathBuf::from("/dev/disk/by-id/nvme-Samsung_SSD_990_PRO_1TB_S6B0NS0W123456")
    );
    assert!(primary.is_physical_device());
    // /dev paths are always raw and must not be probed with qemu-img
    assert_eq!(primary.format, DiskFormat::Raw);
}

#[test]
fn test_disk_roles_qcow2_system_disk_still_snapshotable() {
    let vm_dir = Path::new("/home/user/vms/fedora");
    let script_path = vm_dir.join("launch.sh");
    let content = r#"#!/bin/bash
VM_DIR="$(dirname "$(readlink -f "$0")")"
DISK="$VM_DIR/fedora.qcow2"

qemu-system-x86_64 \
    -drive if=pflash,format=raw,readonly=on,file=/usr/share/OVMF/OVMF_CODE.fd \
    -drive file="$DISK",format=qcow2,if=virtio \
    -drive file="$VM_DIR/install.iso",media=cdrom
"#;
    let config = parse_launch_script(&script_path, content).unwrap();

    assert!(config.supports_snapshots());
    let primary = config.primary_disk().unwrap();
    assert!(primary.path.to_string_lossy().ends_with("fedora.qcow2"));
    assert_eq!(primary.role, DiskRole::System);
    assert!(!primary.is_physical_device());
}

#[test]
fn test_physical_device_path_not_resolved_relative() {
    // Absolute /dev paths must pass through resolve_path untouched
    let vm_dir = Path::new("/home/user/vms/x");
    assert_eq!(
        resolve_path("/dev/nvme0n1", vm_dir),
        PathBuf::from("/dev/nvme0n1")
    );
}

#[test]
fn test_disks_scoped_to_default_boot_branch() {
    // vm-curator-generated scripts wrap several qemu-system invocations (one
    // per boot mode) in a `case "$1" in ... esac`, with the default no-args
    // boot branch emitted last. Disk extraction must only look at that final
    // invocation, not merge drives from --cdrom/--floppy branches that
    // reference positional parameters like "$2".
    let vm_dir = Path::new("/home/user/vms/openwrt");
    let script_path = vm_dir.join("launch.sh");
    let content = r#"#!/bin/bash
VM_DIR="$(dirname "$(readlink -f "$0")")"
DISK="$VM_DIR/openwrt.raw"
OVMF_VARS="$VM_DIR/OVMF_VARS.fd"

case "$1" in
    --cdrom)
        qemu-system-x86_64 \
        -drive if=pflash,format=raw,file="$OVMF_VARS" \
        -drive file="$DISK",format=raw,if=virtio,index=0,media=disk \
        -drive file="$2",media=cdrom,index=1
        ;;
    "")
        qemu-system-x86_64 \
        -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.4m.fd \
        -drive if=pflash,format=raw,file="$OVMF_VARS" \
        -drive file="$DISK",format=raw,if=virtio,index=0,media=disk
        ;;
esac
"#;
    let config = parse_launch_script(&script_path, content).unwrap();

    assert_eq!(config.disks.len(), 3);
    let paths: Vec<String> = config
        .disks
        .iter()
        .map(|d| d.path.to_string_lossy().to_string())
        .collect();
    assert!(!paths.iter().any(|p| p.contains('$')));
    assert!(paths.iter().any(|p| p.ends_with("openwrt.raw")));
}

/// An unclosed quote (a value continued on the next line) or non-ASCII text
/// used to panic here, which took down the TUI and every CLI command at
/// startup because discovery parses every launch.sh.
#[test]
fn test_extract_quoted_value_never_panics() {
    assert_eq!(extract_quoted_value("\""), "");
    assert_eq!(extract_quoted_value("\"é"), "é");
    assert_eq!(extract_quoted_value("\"Café VM\" # note"), "Café VM");
    assert_eq!(
        extract_quoted_value("\"$(dirname \"$0\")/disk.img\""),
        "$(dirname \"$0\")/disk.img"
    );
    assert_eq!(extract_quoted_value("'ünï' x"), "ünï");
    assert_eq!(extract_quoted_value("plain # c"), "plain");
}

#[test]
fn test_expand_variables_prefers_longest_name() {
    let mut vars = HashMap::new();
    vars.insert("DISK".to_string(), "a.img".to_string());
    vars.insert("DISK_2".to_string(), "b.img".to_string());
    let dir = Path::new("/vm");
    for _ in 0..20 {
        assert_eq!(expand_variables("$DISK_2", &vars, dir), "b.img");
    }
}

// ---------------------------------------------------------------------------
// Disk format detection without qemu-img
// ---------------------------------------------------------------------------

#[test]
fn test_sniff_disk_header_recognises_common_formats() {
    let mut qcow2 = b"QFI\xfb".to_vec();
    qcow2.extend_from_slice(&3u32.to_be_bytes());
    assert_eq!(sniff_disk_header(&qcow2), Some(DiskFormat::Qcow2));

    let mut qcow1 = b"QFI\xfb".to_vec();
    qcow1.extend_from_slice(&1u32.to_be_bytes());
    assert_eq!(
        sniff_disk_header(&qcow1),
        Some(DiskFormat::Other("qcow".into()))
    );

    assert_eq!(sniff_disk_header(b"KDMV\x01\0\0\0"), Some(DiskFormat::Vmdk));

    let mut vdi = vec![0u8; 0x44];
    vdi[..4].copy_from_slice(b"<<< ");
    vdi[0x40..0x44].copy_from_slice(&[0x7f, 0x10, 0xda, 0xbe]);
    assert_eq!(sniff_disk_header(&vdi), Some(DiskFormat::Vdi));

    assert_eq!(
        sniff_disk_header(b"vhdxfile"),
        Some(DiskFormat::Other("vhdx".into()))
    );
    // Raw images, empty and short files have no magic.
    assert_eq!(sniff_disk_header(&[0u8; 72]), None);
    assert_eq!(sniff_disk_header(b""), None);
    assert_eq!(sniff_disk_header(b"QF"), None);
}

#[test]
fn test_declared_drive_format() {
    assert_eq!(
        declared_drive_format("-drive file=\"$DISK\",format=qcow2,if=virtio"),
        Some("qcow2")
    );
    assert_eq!(
        declared_drive_format("-drive if=pflash,format=raw,readonly=on,file=/x/OVMF_CODE.fd"),
        Some("raw")
    );
    assert_eq!(declared_drive_format("-drive file=a.img,if=ide"), None);
    assert_eq!(
        declared_drive_format("-drive file=a.img,backing_format=qcow2"),
        None
    );
}

/// The real format wins over a misleading extension, firmware and media are
/// classified from the script alone, and none of it needs qemu-img.
#[test]
fn test_guess_disk_format_uses_header_then_declaration_then_extension() {
    let dir = tempfile::tempdir().unwrap();

    let mut qcow2 = b"QFI\xfb".to_vec();
    qcow2.extend_from_slice(&3u32.to_be_bytes());
    qcow2.resize(4096, 0);
    let mislabelled = dir.path().join("disk.img");
    std::fs::write(&mislabelled, &qcow2).unwrap();
    assert_eq!(
        guess_disk_format(&mislabelled, DiskRole::System, Some("raw")),
        DiskFormat::Qcow2
    );

    let raw = dir.path().join("data.bin");
    std::fs::write(&raw, vec![0u8; 4096]).unwrap();
    assert_eq!(
        guess_disk_format(&raw, DiskRole::System, Some("raw")),
        DiskFormat::Raw
    );
    assert_eq!(
        guess_disk_format(&raw, DiskRole::System, None),
        DiskFormat::Raw
    );

    // Firmware and media are not opened at all: a missing file still resolves.
    let missing_fw = dir.path().join("OVMF_CODE.fd");
    assert_eq!(
        guess_disk_format(&missing_fw, DiskRole::Firmware, Some("qcow2")),
        DiskFormat::Qcow2
    );
    assert_eq!(
        guess_disk_format(&dir.path().join("install.iso"), DiskRole::Media, None),
        DiskFormat::from_extension("iso")
    );
    assert_eq!(
        guess_disk_format(Path::new("/dev/sdz"), DiskRole::System, None),
        DiskFormat::Raw
    );
}
