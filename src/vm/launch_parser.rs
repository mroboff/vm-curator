use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::qemu_config::*;

/// Parse a launch.sh script and extract QEMU configuration
pub fn parse_launch_script(script_path: &Path, content: &str) -> Result<QemuConfig> {
    let mut config = QemuConfig {
        raw_script: content.to_string(),
        ..Default::default()
    };

    let vm_dir = script_path.parent().unwrap_or(Path::new("."));

    // Extract emulator
    if let Some(emulator) = extract_emulator(content) {
        config.emulator = emulator;
    }

    // Extract memory
    if let Some(mem) = extract_memory(content) {
        config.memory_mb = mem;
    }

    // Extract CPU cores
    if let Some(cores) = extract_cpu_cores(content) {
        config.cpu_cores = cores;
    }

    // Extract CPU model
    config.cpu_model = extract_cpu_model(content);

    // Extract machine type
    config.machine = extract_machine(content);

    // Extract VGA
    if let Some(vga) = extract_vga(content) {
        config.vga = vga;
    }

    // Extract audio devices
    config.audio_devices = extract_audio_devices(content);

    // Check for KVM
    config.enable_kvm = content.contains("-enable-kvm") || content.contains("-accel kvm");

    // Check for UEFI
    config.uefi = content.contains("OVMF") || content.contains("-bios") && content.contains("efi");

    // Check for TPM
    config.tpm = content.contains("-tpmdev") || content.contains("swtpm");

    // Extract BIOS/ROM path (for classic Mac and other custom firmware)
    config.bios_path = extract_bios_path(content, vm_dir);

    // Extract disks
    config.disks = extract_disks(content, vm_dir);

    // Extract network config
    config.network = extract_network(content);

    // Extract extra arguments we don't specifically parse
    config.extra_args = extract_extra_args(content);

    Ok(config)
}

/// Extract the QEMU emulator command
fn extract_emulator(content: &str) -> Option<QemuEmulator> {
    let emulators = [
        "qemu-system-x86_64",
        "qemu-system-i386",
        "qemu-system-ppc",
        "qemu-system-m68k",
        "qemu-system-arm",
        "qemu-system-aarch64",
    ];

    for emulator in emulators {
        if content.contains(emulator) {
            return Some(QemuEmulator::from_command(emulator));
        }
    }
    None
}

/// Extract memory configuration
fn extract_memory(content: &str) -> Option<u32> {
    for line in content.lines() {
        // Skip comments
        if line.trim_start().starts_with('#') {
            continue;
        }

        // Look for -m flag. QEMU's default unit is MiB, so a bare
        // `-m 16` is 16 MiB — not 16 GiB. Treat the suffix explicitly;
        // retro profiles really do use 8/16/32M.
        if let Some(idx) = line.find("-m ") {
            let rest = &line[idx + 3..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(mem) = digits.parse::<u32>() {
                let suffix = rest[digits.len()..].chars().next();
                let memory_mb = match suffix {
                    Some('G' | 'g') => mem.saturating_mul(1024),
                    Some('K' | 'k') => (mem / 1024).max(1),
                    Some('T' | 't') => mem.saturating_mul(1024 * 1024),
                    Some('M' | 'm') | None => mem,
                    // Unknown suffix: QEMU will reject it, but keep the
                    // numeric value visible rather than guessing GiB.
                    Some(_) => mem,
                };
                return Some(memory_mb);
            }
        }
    }
    None
}

/// Extract CPU cores
fn extract_cpu_cores(content: &str) -> Option<u32> {
    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        // Look for -smp
        if let Some(idx) = line.find("-smp ") {
            let rest = &line[idx + 5..];
            let value: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(cores) = value.parse::<u32>() {
                return Some(cores);
            }
        }
    }
    None
}

/// Extract CPU model
fn extract_cpu_model(content: &str) -> Option<String> {
    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        if let Some(idx) = line.find("-cpu ") {
            let rest = &line[idx + 5..];
            let model: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '\\')
                .collect();
            if !model.is_empty() {
                return Some(model);
            }
        }
    }
    None
}

/// Extract machine type
fn extract_machine(content: &str) -> Option<String> {
    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        if let Some(idx) = line.find("-M ") {
            let rest = &line[idx + 3..];
            let machine: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '\\')
                .collect();
            if !machine.is_empty() {
                return Some(machine);
            }
        }

        if let Some(idx) = line.find("-machine ") {
            let rest = &line[idx + 9..];
            let machine: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != ',' && *c != '\\')
                .collect();
            if !machine.is_empty() {
                return Some(machine);
            }
        }
    }
    None
}

/// Extract VGA type
fn extract_vga(content: &str) -> Option<VgaType> {
    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        if let Some(idx) = line.find("-vga ") {
            let rest = &line[idx + 5..];
            let vga: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '\\' && *c != ')')
                .collect();
            if !vga.is_empty() {
                return Some(VgaType::from_str(&vga));
            }
        }

        // vm-curator's 3D and window-size paths use `-device <vga>` instead of
        // `-vga <type>`. Without this, a virtio-vga-gl VM looks like the
        // default `std` in `vm-curator info` and the configuration screen.
        if let Some(idx) = line.find("-device ") {
            let rest = &line[idx + 8..];
            let device: String = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && *c != '\\' && *c != ',' && *c != ')')
                .collect();
            // The video array quotes device strings containing hostmem and
            // Venus options. The first comma ends the model inside the quote.
            let mapped = match device.trim_matches(['\'', '"']) {
                "VGA" => Some(VgaType::Std),
                "virtio-vga" | "virtio-vga-gl" => Some(VgaType::Virtio),
                "qxl-vga" => Some(VgaType::Qxl),
                "vmware-svga" => Some(VgaType::Vmware),
                _ => None,
            };
            if mapped.is_some() {
                return mapped;
            }
        }
    }
    None
}

/// Extract audio devices
fn extract_audio_devices(content: &str) -> Vec<AudioDevice> {
    let mut devices = Vec::new();

    // Check for SoundBlaster 16
    if content.contains("sb16") || content.contains("SB16") {
        devices.push(AudioDevice::Sb16);
    }

    // Check for AC97
    if content.contains("ac97") || content.contains("AC97") {
        devices.push(AudioDevice::Ac97);
    }

    // Check for Intel HDA
    if content.contains("intel-hda") || content.contains("hda-duplex") {
        devices.push(AudioDevice::Hda);
    }

    // Check for ES1370
    if content.contains("es1370") {
        devices.push(AudioDevice::Es1370);
    }

    devices
}

/// Extract shell variable assignments from the script
fn extract_shell_variables(content: &str, vm_dir: &Path) -> HashMap<String, String> {
    let mut vars = HashMap::new();

    // Pre-populate with common directory variables
    let vm_dir_str = vm_dir.to_string_lossy().to_string();
    vars.insert("VM_DIR".to_string(), vm_dir_str.clone());
    vars.insert("DIR".to_string(), vm_dir_str.clone());

    // Parse variable assignments like: VAR="value" or VAR='value' or VAR=value
    for line in content.lines() {
        let trimmed = line.trim();

        // Skip comments and empty lines
        if trimmed.starts_with('#') || trimmed.is_empty() {
            continue;
        }

        // Look for variable assignments (NAME=value pattern)
        if let Some(eq_pos) = trimmed.find('=') {
            let name = trimmed[..eq_pos].trim();

            // Variable names must be valid shell identifiers
            if !name.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !name.chars().next().unwrap_or('0').is_ascii_digit()
            {
                let value_part = trimmed[eq_pos + 1..].trim();

                // Extract the value, handling quotes with proper nesting
                let value = extract_quoted_value(value_part);

                // Expand any variables in the value
                let expanded = expand_variables(&value, &vars, vm_dir);
                vars.insert(name.to_string(), expanded);
            }
        }
    }

    vars
}

/// Extract a quoted value, handling nested quotes and command substitutions
fn extract_quoted_value(s: &str) -> String {
    if let Some(body) = s.strip_prefix('"') {
        // Find the matching closing quote, accounting for nested quotes in
        // $(). Work in byte offsets from `char_indices`: indexing the string
        // with a char count panics on non-ASCII text, and an unclosed quote
        // (a value continued on the next line) must not panic either — it
        // simply runs to the end of the line.
        let mut depth = 0;
        let mut end = body.len();
        let mut prev = '"';
        for (i, c) in body.char_indices() {
            match c {
                '(' if prev == '$' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                '"' if depth == 0 => {
                    end = i;
                    break;
                }
                _ => {}
            }
            prev = c;
        }

        body[..end].to_string()
    } else if let Some(stripped) = s.strip_prefix('\'') {
        // Single quotes don't nest - find first closing quote
        if let Some(end) = stripped.find('\'') {
            stripped[..end].to_string()
        } else {
            stripped.to_string()
        }
    } else {
        // Unquoted value - take until whitespace or comment
        s.chars()
            .take_while(|c| !c.is_whitespace() && *c != '#')
            .collect()
    }
}

/// Expand shell variables in a string
fn expand_variables(s: &str, vars: &HashMap<String, String>, vm_dir: &Path) -> String {
    let mut result = s.to_string();
    let vm_dir_str = vm_dir.to_string_lossy();

    // Handle $(dirname ...) patterns - replace with vm_dir
    while result.contains("$(dirname") {
        if let Some(start) = result.find("$(dirname") {
            // Find matching closing paren
            let mut depth = 0;
            let mut end = start;
            for (i, c) in result[start..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = start + i;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if end > start {
                result = format!("{}{}{}", &result[..start], vm_dir_str, &result[end + 1..]);
            } else {
                break;
            }
        } else {
            break;
        }
    }

    // Longest names first, so `$DISK` cannot clobber the start of `$DISK_2`
    // (HashMap iteration order made that nondeterministic).
    let mut names: Vec<&String> = vars.keys().collect();
    names.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));

    // Expand ${VAR} format
    for name in &names {
        result = result.replace(&format!("${{{}}}", name), &vars[*name]);
    }

    // Expand $VAR format (must be done after ${VAR} to avoid partial matches)
    for name in &names {
        result = result.replace(&format!("${}", name), &vars[*name]);
    }

    // Handle $HOME
    if result.contains("$HOME") || result.contains("${HOME}") {
        if let Some(home) = dirs::home_dir() {
            let home_str = home.to_string_lossy();
            result = result.replace("${HOME}", &home_str);
            result = result.replace("$HOME", &home_str);
        }
    }

    result
}

/// Extract the primary `qemu-system-*` invocation from the script, including
/// its backslash-continuation lines.
///
/// vm-curator's own generated launch.sh files wrap several invocations (one
/// per boot mode: `--install`, `--cdrom`, `--recovery`, `--floppy`, and the
/// default normal boot) in a `case "$1" in ... esac`. The default/no-args
/// branch - the configuration vm-curator treats as canonical - is always the
/// last invocation emitted, right before the catch-all `*)` branch. Scoping
/// per-invocation parsing (like disks) to that last block, rather than the
/// whole file, avoids mixing in install/cdrom/recovery drives (e.g. `-drive
/// file="$2"`) that belong to other branches.
fn extract_primary_command_block(content: &str) -> &str {
    let emulators = [
        "qemu-system-x86_64",
        "qemu-system-i386",
        "qemu-system-ppc",
        "qemu-system-m68k",
        "qemu-system-arm",
        "qemu-system-aarch64",
    ];

    // Byte ranges of each line (newline included) so the block can be sliced
    // back out of `content` without reconstructing the text.
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for line in content.split_inclusive('\n') {
        lines.push((offset, offset + line.len()));
        offset += line.len();
    }

    let mut start_idx = None;
    for (i, &(s, e)) in lines.iter().enumerate() {
        let trimmed = content[s..e].trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        if emulators.iter().any(|em| trimmed.starts_with(em)) {
            start_idx = Some(i);
        }
    }

    let Some(start_idx) = start_idx else {
        return content;
    };

    let mut end_idx = start_idx;
    while content[lines[end_idx].0..lines[end_idx].1]
        .trim_end()
        .ends_with('\\')
        && end_idx + 1 < lines.len()
    {
        end_idx += 1;
    }

    &content[lines[start_idx].0..lines[end_idx].1]
}

/// Extract disk configurations
fn extract_disks(content: &str, vm_dir: &Path) -> Vec<DiskConfig> {
    let mut disks = Vec::new();

    // Parse variable assignments from the whole script - DISK/ISO/etc. are
    // typically assigned once near the top, outside any invocation block.
    let vars = extract_shell_variables(content, vm_dir);

    let block = extract_primary_command_block(content);

    for line in block.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        // Look for -hda, -hdb, etc.
        for hd in ["hda", "hdb", "hdc", "hdd"] {
            let pattern = format!("-{} ", hd);
            if let Some(idx) = line.find(&pattern) {
                let rest = &line[idx + pattern.len()..];
                if let Some(path) = extract_path_from_arg(rest) {
                    let expanded = expand_variables(&path, &vars, vm_dir);
                    let full_path = resolve_path(&expanded, vm_dir);
                    let format = guess_disk_format(&full_path, DiskRole::System, None);
                    disks.push(DiskConfig {
                        path: full_path,
                        format,
                        interface: "ide".to_string(),
                        role: DiskRole::System,
                    });
                }
            }
        }

        // Look for -drive file=
        if line.contains("-drive") && line.contains("file=") {
            if let Some(path) = extract_drive_file(line) {
                let expanded = expand_variables(&path, &vars, vm_dir);
                let full_path = resolve_path(&expanded, vm_dir);
                let role = if line.contains("if=pflash") {
                    DiskRole::Firmware
                } else if line.contains("media=cdrom") {
                    DiskRole::Media
                } else {
                    DiskRole::System
                };
                let format = guess_disk_format(&full_path, role, declared_drive_format(line));
                let interface = if line.contains("if=virtio") {
                    "virtio"
                } else if line.contains("if=scsi") {
                    "scsi"
                } else {
                    "ide"
                };
                disks.push(DiskConfig {
                    path: full_path,
                    format,
                    interface: interface.to_string(),
                    role,
                });
            }
        }
    }

    disks
}

/// Extract file path from -drive file= argument
fn extract_drive_file(line: &str) -> Option<String> {
    if let Some(idx) = line.find("file=") {
        let rest = &line[idx + 5..];
        // Handle quoted paths
        if let Some(inner) = rest.strip_prefix('"') {
            let end = inner.find('"')?;
            return Some(inner[..end].to_string());
        }
        // Handle unquoted paths
        let path: String = rest
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != ',' && *c != '\\')
            .collect();
        if !path.is_empty() {
            return Some(path);
        }
    }
    None
}

/// Extract a path from an argument
fn extract_path_from_arg(arg: &str) -> Option<String> {
    let trimmed = arg.trim();
    if let Some(inner) = trimmed.strip_prefix('"') {
        let end = inner.find('"')?;
        return Some(inner[..end].to_string());
    }
    if let Some(inner) = trimmed.strip_prefix('\'') {
        let end = inner.find('\'')?;
        return Some(inner[..end].to_string());
    }
    let path: String = trimmed
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != '\\')
        .collect();
    if !path.is_empty() && !path.starts_with('-') {
        Some(path)
    } else {
        None
    }
}

/// Resolve a path relative to VM directory
fn resolve_path(path: &str, vm_dir: &Path) -> PathBuf {
    let path = path.replace("$DIR", &vm_dir.to_string_lossy());
    let path = path.replace("${DIR}", &vm_dir.to_string_lossy());
    let path = path.replace("$(dirname $0)", &vm_dir.to_string_lossy());

    let p = PathBuf::from(&path);
    if p.is_absolute() {
        p
    } else {
        vm_dir.join(p)
    }
}

/// Work out a drive's image format without running `qemu-img`.
///
/// Discovery used to spawn `qemu-img info` for every existing file named in
/// every launch.sh - firmware and ISOs included - which on a large library
/// meant well over a hundred sequential subprocesses at startup and on every
/// CLI command. Instead:
///
/// * firmware and install media are never opened: the script's `format=`
///   (or the file extension) is all that is needed for them;
/// * disks are identified by their header magic, read directly;
/// * if the header is not one we know, the script's explicit `format=` wins,
///   then the extension.
fn guess_disk_format(path: &Path, role: DiskRole, declared: Option<&str>) -> DiskFormat {
    // Physical block devices are always raw; don't open them (the device
    // node may not be readable by the current user).
    if path.starts_with("/dev") {
        return DiskFormat::Raw;
    }

    let mut readable_without_magic = false;
    if role == DiskRole::System {
        match sniff_disk_format(path) {
            Some(Some(format)) => return format,
            Some(None) => readable_without_magic = true,
            None => {}
        }
    }

    if let Some(declared) = declared {
        return disk_format_from_name(declared);
    }

    // A readable disk with no known header is a raw image whatever it is
    // called (this is also what `qemu-img info` reports for it).
    if readable_without_magic {
        return DiskFormat::Raw;
    }

    path.extension()
        .and_then(|ext| ext.to_str())
        .map(DiskFormat::from_extension)
        .unwrap_or(DiskFormat::Raw)
}

fn disk_format_from_name(name: &str) -> DiskFormat {
    match name.to_lowercase().as_str() {
        "qcow2" => DiskFormat::Qcow2,
        "raw" => DiskFormat::Raw,
        "vmdk" => DiskFormat::Vmdk,
        "vdi" => DiskFormat::Vdi,
        other => DiskFormat::Other(other.to_string()),
    }
}

/// The value of `format=` in a `-drive` option list, if present.
fn declared_drive_format(line: &str) -> Option<&str> {
    let idx = line.find("format=")?;
    // Must be an option of its own, not the tail of another key.
    if idx > 0 && !matches!(line.as_bytes()[idx - 1], b',' | b' ' | b'"' | b'\'') {
        return None;
    }
    let rest = &line[idx + "format=".len()..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// Identify an image by its header magic. The outer `None` means the file
/// could not be read; `Some(None)` means it was read and has no header we
/// recognise (raw images have none).
fn sniff_disk_format(path: &Path) -> Option<Option<DiskFormat>> {
    use std::io::Read;

    let mut header = [0u8; 72];
    let mut file = std::fs::File::open(path).ok()?;
    let mut filled = 0;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(sniff_disk_header(&header[..filled]))
}

fn sniff_disk_header(header: &[u8]) -> Option<DiskFormat> {
    let other = |name: &str| Some(DiskFormat::Other(name.to_string()));

    if header.starts_with(b"QFI\xfb") {
        // Same magic for the legacy v1 format; the big-endian version follows.
        let version = header
            .get(4..8)
            .map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]]));
        return match version {
            Some(1) => other("qcow"),
            _ => Some(DiskFormat::Qcow2),
        };
    }
    if header.starts_with(b"KDMV")
        || header.starts_with(b"COWD")
        || header.starts_with(b"# Disk DescriptorFile")
    {
        return Some(DiskFormat::Vmdk);
    }
    // VirtualBox VDI: image signature 0xBEDA107F (little-endian) at 0x40.
    if header.get(0x40..0x44) == Some(&[0x7f, 0x10, 0xda, 0xbe]) {
        return Some(DiskFormat::Vdi);
    }
    if header.starts_with(b"vhdxfile") {
        return other("vhdx");
    }
    if header.starts_with(b"conectix") {
        return other("vpc");
    }
    if header.starts_with(b"QED\0") {
        return other("qed");
    }
    if header.starts_with(b"LUKS\xba\xbe") {
        return other("luks");
    }
    None
}

/// Extract network configuration
fn extract_network(content: &str) -> Option<NetworkConfig> {
    let mut config = NetworkConfig::default();
    let mut has_network = false;

    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }

        // Check for network model via -device
        if line.contains("-device") {
            // Extract network device model from -device lines
            if line.contains("virtio-net") {
                config.model = "virtio-net".to_string();
                has_network = true;
            } else if line.contains("e1000") && line.contains("netdev=") {
                config.model = "e1000".to_string();
                has_network = true;
            } else if line.contains("rtl8139") && line.contains("netdev=") {
                config.model = "rtl8139".to_string();
                has_network = true;
            }
        }

        // Check for network model via -net nic
        if line.contains("-net nic") || line.contains("-nic") {
            has_network = true;

            if line.contains("model=virtio") {
                config.model = "virtio-net".to_string();
            } else if line.contains("model=e1000") {
                config.model = "e1000".to_string();
            } else if line.contains("model=rtl8139") {
                config.model = "rtl8139".to_string();
            }
        }

        // Check for netdev backends
        if line.contains("-netdev") {
            has_network = true;

            if line.contains("passt") {
                config.backend = NetworkBackend::Passt;
                config.user_net = false;
            } else if line.contains("bridge") {
                config.user_net = false;
                // Extract bridge name
                if let Some(idx) = line.find("br=") {
                    let rest = &line[idx + 3..];
                    let bridge: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                        .collect();
                    config.backend = NetworkBackend::Bridge(bridge.clone());
                    config.bridge = Some(bridge);
                } else {
                    config.backend = NetworkBackend::Bridge("qemubr0".to_string());
                    config.bridge = Some("qemubr0".to_string());
                }
            } else if line.contains("user") {
                config.user_net = true;
                config.backend = NetworkBackend::User;

                // Extract port forwards from hostfwd
                config.port_forwards = extract_port_forwards(line);
            }
        }

        // Check for -net user/bridge (legacy format)
        if line.contains("-net user") {
            has_network = true;
            config.user_net = true;
            config.backend = NetworkBackend::User;
            config.port_forwards.extend(extract_port_forwards(line));
        }

        if line.contains("-net bridge") {
            has_network = true;
            config.user_net = false;
            if let Some(idx) = line.find("br=") {
                let rest = &line[idx + 3..];
                let bridge: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                config.backend = NetworkBackend::Bridge(bridge.clone());
                config.bridge = Some(bridge);
            }
        }

        // Extract MAC address. QEMU accepts `mac=...` on either the
        // -device line (most common) or the -netdev line.
        if (line.contains("-device") || line.contains("-netdev") || line.contains("-nic"))
            && line.contains("mac=")
        {
            if let Some(idx) = line.find("mac=") {
                let rest = &line[idx + 4..];
                let mac: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit() || *c == ':')
                    .collect();
                if crate::vm::mac::is_valid_mac(&mac) {
                    config.mac_address = Some(mac.to_lowercase());
                    has_network = true;
                }
            }
        }
    }

    if has_network || content.contains("-net") || content.contains("-nic") {
        Some(config)
    } else {
        None
    }
}

/// Extract port forwarding rules from a hostfwd string
fn extract_port_forwards(line: &str) -> Vec<PortForward> {
    let mut forwards = Vec::new();

    // Find each hostfwd= segment
    let mut search_from = 0;
    while let Some(idx) = line[search_from..].find("hostfwd=") {
        let start = search_from + idx + 8; // skip "hostfwd="
        let rest = &line[start..];

        // Format: protocol::hostport-:guestport
        // Or: protocol:addr:hostport-:guestport
        let segment: String = rest
            .chars()
            .take_while(|c| *c != ',' && !c.is_whitespace() && *c != '\\')
            .collect();

        if let Some(pf) = parse_hostfwd_segment(&segment) {
            forwards.push(pf);
        }

        search_from = start + segment.len();
    }

    forwards
}

/// Parse a single hostfwd segment like "tcp::2222-:22"
fn parse_hostfwd_segment(segment: &str) -> Option<PortForward> {
    // Split on the dash separator between host and guest
    let parts: Vec<&str> = segment.splitn(2, '-').collect();
    if parts.len() != 2 {
        return None;
    }

    let host_part = parts[0]; // "tcp::2222" or "tcp:addr:2222"
    let guest_part = parts[1]; // ":22" or ":addr:22"

    // Parse protocol from the beginning
    let protocol = if host_part.starts_with("udp") {
        PortProtocol::Udp
    } else {
        PortProtocol::Tcp
    };

    // Extract host port (last number in host_part after protocol)
    let host_port: u16 = host_part.rsplit(':').next()?.parse().ok()?;

    // Extract guest port (last number in guest_part)
    let guest_port: u16 = guest_part.rsplit(':').next()?.parse().ok()?;

    Some(PortForward {
        protocol,
        host_port,
        guest_port,
    })
}

/// Extract BIOS/ROM path from -bios argument
///
/// Parses lines like `-bios "$ROM"` and resolves shell variables.
/// Filters out OVMF/EFI paths (those are handled by UEFI detection).
fn extract_bios_path(content: &str, vm_dir: &Path) -> Option<PathBuf> {
    let vars = extract_shell_variables(content, vm_dir);

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }

        if let Some(idx) = trimmed.find("-bios ") {
            let rest = &trimmed[idx + 6..];
            let raw_path = if let Some(inner) = rest.strip_prefix('"') {
                // Quoted path like -bios "$ROM"
                if let Some(end) = inner.find('"') {
                    inner[..end].to_string()
                } else {
                    inner.to_string()
                }
            } else {
                // Unquoted path
                rest.chars()
                    .take_while(|c| !c.is_whitespace() && *c != '\\')
                    .collect()
            };

            // Expand shell variables
            let expanded = expand_variables(&raw_path, &vars, vm_dir);
            let path = resolve_path(&expanded, vm_dir);

            // Filter out OVMF/EFI paths - those are UEFI firmware, not BIOS ROMs
            let path_str = path.to_string_lossy().to_lowercase();
            if path_str.contains("ovmf") || path_str.contains("efi") || path_str.contains("uefi") {
                continue;
            }

            return Some(path);
        }
    }
    None
}

/// Extract extra arguments we don't specifically handle
fn extract_extra_args(content: &str) -> Vec<String> {
    let mut args = Vec::new();

    // Look for display settings generically (handles gtk, sdl, vnc, spice-app, etc.)
    for line in content.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some(idx) = line.find("-display ") {
            let rest = &line[idx + 9..];
            // Extract the display backend (supports hyphenated names like spice-app)
            let backend: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '-')
                .collect();
            if !backend.is_empty() {
                args.push(format!("-display {}", backend));
                break;
            }
        }
    }

    // Look for USB
    if content.contains("-usb") {
        args.push("-usb".to_string());
    }

    // Look for RTC settings
    if content.contains("-rtc base=localtime") {
        args.push("-rtc base=localtime".to_string());
    }

    args
}

#[cfg(test)]
#[path = "tests/launch_parser.rs"]
mod tests;
