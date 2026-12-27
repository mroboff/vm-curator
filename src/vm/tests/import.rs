use super::*;
use std::path::Path;

#[test]
fn test_parse_libvirt_xml_kvm_domain() {
    let xml = r#"
<domain type='kvm'>
  <name>test-vm</name>
  <memory unit='KiB'>2097152</memory>
  <vcpu>4</vcpu>
  <os>
    <type arch='x86_64' machine='pc-q35-8.2'>hvm</type>
    <loader readonly='yes' type='pflash'>/usr/share/OVMF/OVMF_CODE.fd</loader>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <disk type='file' device='disk'>
      <driver name='qemu' type='qcow2'/>
      <source file='/var/lib/libvirt/images/test-vm.qcow2'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <interface type='bridge'>
      <source bridge='br0'/>
      <model type='virtio'/>
    </interface>
    <graphics type='spice'/>
    <video>
      <model type='qxl'/>
    </video>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/etc/libvirt/qemu/test-vm.xml")).unwrap();

    assert_eq!(vm.name, "test-vm");
    assert_eq!(vm.qemu_config.memory_mb, 2048);
    assert_eq!(vm.qemu_config.cpu_cores, 4);
    assert_eq!(vm.qemu_config.emulator, "qemu-system-x86_64");
    assert_eq!(vm.qemu_config.machine, Some("q35".to_string()));
    assert!(vm.qemu_config.uefi);
    assert!(vm.qemu_config.enable_kvm);
    assert_eq!(vm.qemu_config.vga, "qxl");
    assert_eq!(vm.qemu_config.display, "spice-app");
    assert_eq!(vm.qemu_config.network_backend, "bridge");
    assert_eq!(vm.qemu_config.bridge_name, Some("br0".to_string()));
    assert_eq!(vm.qemu_config.network_model, "virtio-net-pci");
    assert_eq!(vm.qemu_config.disk_interface, "virtio");
    assert_eq!(
        vm.disk_paths,
        vec![PathBuf::from("/var/lib/libvirt/images/test-vm.qcow2")]
    );
}

#[test]
fn test_parse_libvirt_xml_rejects_xen() {
    let xml = r#"
<domain type='xen'>
  <name>xen-vm</name>
  <memory unit='KiB'>1048576</memory>
  <vcpu>2</vcpu>
</domain>
"#;

    let result = parse_libvirt_xml_str(xml, Path::new("/etc/libvirt/qemu/xen-vm.xml"));
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("xen"));
}

#[test]
fn test_parse_libvirt_xml_network_downgrade() {
    let xml = r#"
<domain type='kvm'>
  <name>net-test</name>
  <memory unit='KiB'>1048576</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='pc-q35-8.2'>hvm</type>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <interface type='network'>
      <source network='default'/>
      <model type='e1000'/>
    </interface>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/test.xml")).unwrap();
    assert_eq!(vm.qemu_config.network_backend, "user");
    assert!(vm
        .import_notes
        .iter()
        .any(|n| n.contains("libvirt virtual network")));
}

#[test]
fn test_parse_libvirt_xml_macvtap_downgrade() {
    let xml = r#"
<domain type='kvm'>
  <name>macvtap-test</name>
  <memory unit='KiB'>1048576</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64'>hvm</type>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <interface type='direct'>
      <source dev='eth0' mode='bridge'/>
      <model type='virtio'/>
    </interface>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/test.xml")).unwrap();
    assert_eq!(vm.qemu_config.network_backend, "user");
    assert!(vm.import_notes.iter().any(|n| n.contains("macvtap")));
}

#[test]
fn test_parse_quickemu_conf() {
    let conf = r#"
guest_os="linux"
ram="4G"
cpu_cores=4
disk_img="ubuntu-22.04/ubuntu-22.04.qcow2"
boot="efi"
tpm="on"
"#;

    let vm =
        parse_quickemu_conf_str(conf, Path::new("/home/user/quickemu/ubuntu-22.04.conf")).unwrap();

    assert_eq!(vm.name, "ubuntu-22.04");
    assert_eq!(vm.qemu_config.memory_mb, 4096);
    assert_eq!(vm.qemu_config.cpu_cores, 4);
    assert!(vm.qemu_config.uefi);
    assert!(vm.qemu_config.tpm);
    assert!(vm.qemu_config.enable_kvm);
}

#[test]
fn test_parse_quickemu_ram() {
    assert_eq!(parse_quickemu_ram("4G"), 4096);
    assert_eq!(parse_quickemu_ram("2048M"), 2048);
    assert_eq!(parse_quickemu_ram("2048"), 2048);
    assert_eq!(parse_quickemu_ram(""), 0);
    assert_eq!(parse_quickemu_ram("8G"), 8192);
}

#[test]
fn test_detect_os_profile() {
    assert_eq!(
        detect_os_profile("Windows 11"),
        Some("windows-11".to_string())
    );
    assert_eq!(
        detect_os_profile("ubuntu-22.04"),
        Some("linux-ubuntu".to_string())
    );
    assert_eq!(
        detect_os_profile("FreeBSD-14"),
        Some("bsd-freebsd".to_string())
    );
    assert_eq!(detect_os_profile("my-custom-vm"), None);
    assert_eq!(
        detect_os_profile("fedora-39"),
        Some("linux-fedora".to_string())
    );
}

#[test]
fn test_normalize_machine_type() {
    assert_eq!(normalize_machine_type("pc-q35-8.2"), "q35");
    assert_eq!(normalize_machine_type("pc-i440fx-8.2"), "pc");
    assert_eq!(normalize_machine_type("pc"), "pc");
    assert_eq!(normalize_machine_type("virt"), "virt");
    assert_eq!(normalize_machine_type(""), "");
}

#[test]
fn test_map_network_bridge() {
    let mut notes = Vec::new();
    let (backend, bridge, model) = map_network("bridge", "virtio", "br0", &mut notes);
    assert_eq!(backend, "bridge");
    assert_eq!(bridge, Some("br0".to_string()));
    assert_eq!(model, "virtio-net-pci");
    assert!(notes.is_empty());
}

#[test]
fn test_map_disk_bus() {
    assert_eq!(map_disk_bus("virtio"), "virtio");
    assert_eq!(map_disk_bus("sata"), "ide");
    assert_eq!(map_disk_bus("ide"), "ide");
    assert_eq!(map_disk_bus("scsi"), "scsi");
}

#[test]
fn test_map_emulator_path() {
    assert_eq!(
        map_emulator_path("/usr/bin/qemu-system-x86_64", "x86_64"),
        "qemu-system-x86_64"
    );
    assert_eq!(
        map_emulator_path("/usr/bin/qemu-system-aarch64", "aarch64"),
        "qemu-system-aarch64"
    );
    assert_eq!(
        map_emulator_path("/some/weird/path", "x86_64"),
        "qemu-system-x86_64"
    );
}

#[test]
fn test_convert_memory_to_kib() {
    assert_eq!(convert_memory_to_kib(2097152, "KiB"), 2097152);
    assert_eq!(convert_memory_to_kib(2048, "MiB"), 2048 * 1024);
    // SI units: 2048 MB = 2_048_000_000 bytes. This used to come out 1000x
    // too small (2048 MB -> 2000 KiB, i.e. a 1 MiB guest).
    assert_eq!(convert_memory_to_kib(2048, "MB"), 2_000_000);
    assert_eq!(convert_memory_to_kib(4, "GB"), 3_906_250);
    assert_eq!(convert_memory_to_kib(2, "GiB"), 2 * 1024 * 1024);
}

#[test]
fn test_parse_libvirt_xml_name_falls_back_to_file_stem() {
    // No <name> element: the VM name should derive from the config file stem.
    let xml = r#"
<domain type='qemu'>
  <memory unit='MiB'>1024</memory>
  <vcpu>1</vcpu>
  <os>
    <type arch='x86_64'>hvm</type>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/etc/libvirt/qemu/my-domain.xml")).unwrap();
    assert_eq!(vm.name, "my-domain");
    // domain type 'qemu' is supported but not KVM.
    assert!(!vm.qemu_config.enable_kvm);
    assert_eq!(vm.qemu_config.cpu_model, None);
    assert_eq!(vm.qemu_config.memory_mb, 1024);
}

#[test]
fn test_parse_libvirt_xml_multiple_disks_skips_sourceless() {
    // Three <disk> elements but the middle one has no <source>; it must be
    // skipped so disk order and bus mapping stay aligned.
    let xml = r#"
<domain type='kvm'>
  <name>multi-disk</name>
  <memory unit='KiB'>1048576</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64'>hvm</type>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <disk type='file' device='disk'>
      <source file='/images/a.qcow2'/>
      <target dev='vda' bus='virtio'/>
    </disk>
    <disk type='file' device='cdrom'>
      <target dev='sdb' bus='sata'/>
    </disk>
    <disk type='file' device='disk'>
      <source file='/images/c.qcow2'/>
      <target dev='vdc' bus='scsi'/>
    </disk>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/test.xml")).unwrap();
    assert_eq!(
        vm.disk_paths,
        vec![
            PathBuf::from("/images/a.qcow2"),
            PathBuf::from("/images/c.qcow2"),
        ]
    );
    // disk_interface comes from the first disk's bus (virtio).
    assert_eq!(vm.qemu_config.disk_interface, "virtio");
}

#[test]
fn test_parse_libvirt_xml_skips_cdrom_with_source() {
    // A CD-ROM with an ISO source must not be imported as a writable VM disk.
    // This used to make the ISO the primary disk (or copy it as a phantom disk).
    let xml = r#"
<domain type='kvm'>
  <name>cdrom-test</name>
  <memory unit='KiB'>1048576</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64'>hvm</type>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <disk type='file' device='cdrom'>
      <source file='/images/install.iso'/>
      <target dev='sda' bus='sata'/>
    </disk>
    <disk type='file' device='disk'>
      <source file='/images/system.qcow2'/>
      <target dev='vda' bus='virtio'/>
    </disk>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/test.xml")).unwrap();
    assert_eq!(vm.disk_paths, vec![PathBuf::from("/images/system.qcow2")]);
    assert_eq!(vm.qemu_config.disk_interface, "virtio");
    assert!(vm
        .import_notes
        .iter()
        .any(|note| note.contains("Skipped cdrom device")));
}

#[test]
fn test_parse_libvirt_xml_with_tpm() {
    let xml = r#"
<domain type='kvm'>
  <name>tpm-test</name>
  <memory unit='MiB'>4096</memory>
  <vcpu>2</vcpu>
  <os>
    <type arch='x86_64' machine='pc-q35-8.2'>hvm</type>
    <loader readonly='yes' type='pflash'>/usr/share/OVMF/OVMF_CODE.fd</loader>
  </os>
  <devices>
    <emulator>/usr/bin/qemu-system-x86_64</emulator>
    <tpm model='tpm-tis'>
      <backend type='emulator' version='2.0'/>
    </tpm>
  </devices>
</domain>
"#;

    let vm = parse_libvirt_xml_str(xml, Path::new("/test.xml")).unwrap();
    assert!(vm.qemu_config.tpm);
    assert!(vm.qemu_config.uefi);
    assert_eq!(vm.qemu_config.memory_mb, 4096);
}

#[test]
fn test_execute_import_refuses_when_no_disk_exists() -> Result<()> {
    let library = tempfile::tempdir()?;
    let vm = ImportableVm {
        name: "No Disks".to_string(),
        config_path: PathBuf::from("/nonexistent/no-disks.xml"),
        source: ImportSource::Libvirt,
        qemu_config: WizardQemuConfig::default(),
        disk_paths: vec![PathBuf::from("/nonexistent/disk.qcow2")],
        detected_os_profile: None,
        import_notes: vec!["Disk 1 does not exist".to_string()],
        disks_readable: vec![false],
    };

    let error = execute_import(
        library.path(),
        &vm,
        "No Disks",
        "no-disks",
        ImportDiskAction::Copy,
    )
    .unwrap_err();

    assert!(error.to_string().contains("No existing disk images"));
    assert!(!library.path().join("no-disks").exists());
    Ok(())
}

#[test]
fn test_execute_import_attaches_extra_disks() -> Result<()> {
    let source_dir = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let first = source_dir.path().join("system.img");
    let second = source_dir.path().join("data.img");
    std::fs::write(&first, b"system disk")?;
    std::fs::write(&second, b"data disk")?;

    let vm = ImportableVm {
        name: "Two Disks".to_string(),
        config_path: source_dir.path().join("two.conf"),
        source: ImportSource::Libvirt,
        qemu_config: WizardQemuConfig::default(),
        disk_paths: vec![first, second],
        detected_os_profile: None,
        import_notes: Vec::new(),
        disks_readable: vec![true, true],
    };

    let vm_dir = execute_import(
        library.path(),
        &vm,
        "Two Disks",
        "two-disks",
        ImportDiskAction::Copy,
    )?;
    let launch_script = std::fs::read_to_string(vm_dir.join("launch.sh"))?;

    assert!(launch_script.contains("EXTRA_DISKS_ARGS"));
    assert!(launch_script.contains("two-disks-disk2.raw"));
    assert!(launch_script.contains("index=1"));
    assert!(launch_script.contains("\"${EXTRA_DISKS_ARGS[@]}\""));

    let syntax = std::process::Command::new("bash")
        .arg("-n")
        .arg(vm_dir.join("launch.sh"))
        .status()?;
    assert!(syntax.success(), "generated launch.sh must parse");
    Ok(())
}

#[test]
fn test_execute_import_preserves_raw_img_disk_format() -> Result<()> {
    let source_dir = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let source_disk = source_dir.path().join("source.img");
    let disk_bytes = b"raw image fixture";
    std::fs::write(&source_disk, disk_bytes)?;

    let vm = ImportableVm {
        name: "Imported Raw".to_string(),
        config_path: source_dir.path().join("raw.conf"),
        source: ImportSource::Quickemu,
        qemu_config: WizardQemuConfig::default(),
        disk_paths: vec![source_disk.clone()],
        detected_os_profile: None,
        import_notes: Vec::new(),
        disks_readable: vec![true],
    };

    let vm_dir = execute_import(
        library.path(),
        &vm,
        "Imported Raw",
        "imported-raw",
        ImportDiskAction::Copy,
    )?;
    let imported_disk = vm_dir.join("imported-raw.raw");

    assert_eq!(std::fs::read(&imported_disk)?, disk_bytes);
    assert_eq!(std::fs::read(&source_disk)?, disk_bytes);

    let launch_script = std::fs::read_to_string(vm_dir.join("launch.sh"))?;
    assert!(launch_script.contains("DISK=\"$VM_DIR/imported-raw.raw\""));
    assert!(launch_script.contains("format=raw,if=ide,index=0,media=disk"));
    Ok(())
}

#[test]
fn test_extra_ide_disks_leave_cdrom_unit_free() {
    // Install / --cdrom modes attach the ISO at IDE index=1; an extra IDE
    // disk there makes QEMU refuse to start.
    let disks = vec![
        ("a-disk2.qcow2".to_string(), DiskImageFormat::Qcow2),
        ("a-disk3.qcow2".to_string(), DiskImageFormat::Qcow2),
        ("a-disk4.qcow2".to_string(), DiskImageFormat::Qcow2),
    ];
    let section = extra_disks_section(&disks, "ide");
    assert!(!section.contains("if=ide,index=1,"));
    assert!(section.contains("a-disk2.qcow2,format=qcow2,if=ide,index=2,"));
    assert!(section.contains("a-disk3.qcow2,format=qcow2,if=ide,index=3,"));
    // No IDE unit left: fall back to virtio instead of an unlaunchable script.
    assert!(section.contains("a-disk4.qcow2,format=qcow2,if=virtio,index=3,"));

    let section = extra_disks_section(&disks[..1], "virtio");
    assert!(section.contains("if=virtio,index=1,"));
}

/// A libvirt config can name a block device or directory as a disk. Importing
/// with "copy" would image the whole device; "move" would rename the node.
#[test]
fn test_execute_import_rejects_non_regular_disks() -> Result<()> {
    let library = tempfile::tempdir()?;
    let source_dir = tempfile::tempdir()?;
    for not_a_file in [PathBuf::from("/dev/null"), source_dir.path().to_path_buf()] {
        let vm = ImportableVm {
            name: "Block".to_string(),
            config_path: PathBuf::from("/nonexistent/block.xml"),
            source: ImportSource::Libvirt,
            qemu_config: WizardQemuConfig::default(),
            disk_paths: vec![not_a_file.clone()],
            detected_os_profile: None,
            import_notes: Vec::new(),
            disks_readable: vec![true],
        };
        let error = execute_import(
            library.path(),
            &vm,
            "Block",
            "block",
            ImportDiskAction::Copy,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("not a regular disk image"),
            "{not_a_file:?}: {error}"
        );
        assert!(!library.path().join("block").exists());
    }
    Ok(())
}
