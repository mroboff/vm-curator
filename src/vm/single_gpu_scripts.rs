//! Single GPU Passthrough Script Generation
//!
//! Generates scripts for single GPU passthrough scenarios where the user's primary
//! GPU is passed to a VM, requiring the display manager to be stopped.
//!
//! For single-GPU passthrough, Looking Glass is NOT used because the display
//! goes directly to physical monitors connected to the passed-through GPU.

use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use regex::Regex;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

// Lazy-compiled regexes for QEMU command extraction/modification
// These are used in extract_qemu_command_for_passthrough() and compiled once

/// Regex to match -name "..." arguments
static RE_NAME: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"-name\s+["'][^"']+["']"#).expect("Invalid regex: RE_NAME"));

/// Regex to match -display arguments
static RE_DISPLAY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-display\s+\S+(,\S+)*").expect("Invalid regex: RE_DISPLAY"));

/// Regex to match -vga arguments
static RE_VGA: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-vga\s+\S+").expect("Invalid regex: RE_VGA"));

/// Regex to match emulated graphics `-device` arguments (virtio-vga-gl, qxl, VGA,
/// etc.). In single-GPU passthrough the physical card drives the display, so any
/// emulated graphics device must be removed — otherwise QEMU aborts because a GL
/// display device is requested with `-display none`/`-vga none` (#58).
static RE_GRAPHICS_DEVICE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"-device\s+(virtio-vga-gl|virtio-vga|virtio-gpu-gl-pci|virtio-gpu-gl|virtio-gpu-pci|virtio-gpu|qxl-vga|qxl|cirrus-vga|vmware-svga|ati-vga|bochs-display|ramfb|secondary-vga|VGA)[^\s\\]*",
    )
    .expect("Invalid regex: RE_GRAPHICS_DEVICE")
});

/// Regex to match -audiodev arguments
static RE_AUDIODEV: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-audiodev\s+\S+(,\S+)*").expect("Invalid regex: RE_AUDIODEV"));

/// Regex to match sound/audio device arguments
static RE_SOUNDHW: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"-device\s+(intel-hda|ich9-intel-hda|hda-duplex|hda-micro|hda-output|AC97|sb16)[,\s]?[^\s\\]*")
        .expect("Invalid regex: RE_SOUNDHW")
});

/// Regex to match -cdrom arguments
static RE_CDROM: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"-cdrom\s+("[^"]+"|'[^']+'|\$\w+|\S+)"#).expect("Invalid regex: RE_CDROM")
});

/// Regex to match -drive with media=cdrom
static RE_DRIVE_CDROM: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"-drive\s+[^\s\\]*media=cdrom[^\s\\]*").expect("Invalid regex: RE_DRIVE_CDROM")
});

/// Regex to match -drive with $ISO variable
static RE_DRIVE_ISO: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"-drive\s+[^\s\\]*file="\$ISO"[^\s\\]*"#).expect("Invalid regex: RE_DRIVE_ISO")
});

/// Regex to match empty continuation lines
static RE_EMPTY_CONT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\\\n\s*\\\n").expect("Invalid regex: RE_EMPTY_CONT"));

/// Regex to match -cpu host
static RE_CPU_HOST: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-cpu\s+host\b").expect("Invalid regex: RE_CPU_HOST"));

/// Regex to match -machine arguments
static RE_MACHINE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-machine\s+(\S+)").expect("Invalid regex: RE_MACHINE"));

/// Regex to match -boot order=d
static RE_BOOT_D: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"-boot\s+order=d\b").expect("Invalid regex: RE_BOOT_D"));

use crate::hardware::SingleGpuConfig;
use crate::vm::lifecycle::{load_pci_passthrough, load_usb_passthrough};
use crate::vm::DiscoveredVm;

/// CPU flags that hide the hypervisor from the guest (#71). `kvm=off` masks the
/// KVM CPUID signature and `hv_vendor_id` replaces the Hyper-V vendor string
/// (the value is arbitrary); the hv_* enlightenments keep Windows responsive.
const HIDE_KVM_CPU_FLAGS: &str =
    "host,kvm=off,hv_vendor_id=AuthenticAMD,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time";

/// Generated scripts for single GPU passthrough
#[derive(Debug)]
pub struct GeneratedScripts {
    /// Path to the start script
    pub start_script: PathBuf,
    /// Path to the restore script
    pub restore_script: PathBuf,
}

/// Components extracted from the VM's launch.sh script
#[derive(Debug, Default)]
struct LaunchScriptComponents {
    /// DISK variable definition (e.g., DISK="$VM_DIR/disk.qcow2")
    disk_var: Option<String>,
    /// ISO variable definition
    iso_var: Option<String>,
    /// OVMF_CODE path
    ovmf_code: Option<String>,
    /// OVMF_VARS path (editable copy)
    ovmf_vars: Option<String>,
    /// TPM directory path
    tpm_dir: Option<String>,
    /// Whether TPM is enabled
    has_tpm: bool,
    /// Whether UEFI is enabled
    has_uefi: bool,
    /// SMBIOS_OPTS array definition
    smbios_opts: Option<String>,
    /// Shared folders QEMU args array/scalar definition
    shared_folders_args: Option<String>,
}

/// Parse the launch.sh script to extract important components
fn parse_launch_script(content: &str) -> LaunchScriptComponents {
    let mut components = LaunchScriptComponents::default();
    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();

        // Check for DISK variable
        if trimmed.starts_with("DISK=") {
            components.disk_var = Some(trimmed.to_string());
        }

        // Check for ISO variable
        if trimmed.starts_with("ISO=") {
            components.iso_var = Some(trimmed.to_string());
        }

        // Check for shared folders args (new multi-line array, or legacy scalar)
        if trimmed.starts_with("SHARED_FOLDERS_ARGS=(") {
            let mut shared_block = String::new();
            shared_block.push_str(lines[i]);
            shared_block.push('\n');

            if !line_closes_shell_array(lines[i]) {
                i += 1;
                while i < lines.len() {
                    shared_block.push_str(lines[i]);
                    shared_block.push('\n');
                    if line_closes_shell_array(lines[i]) {
                        break;
                    }
                    i += 1;
                }
            }
            components.shared_folders_args = Some(shared_block);
        } else if trimmed.starts_with("SHARED_FOLDERS_ARGS=") {
            components.shared_folders_args = Some(trimmed.to_string());
        }

        // Check for OVMF paths
        if trimmed.starts_with("OVMF_CODE=") {
            if let Some(path) = extract_quoted_value(trimmed, "OVMF_CODE=") {
                components.ovmf_code = Some(path);
            }
        }
        if trimmed.starts_with("OVMF_VARS=") {
            if let Some(path) = extract_quoted_value(trimmed, "OVMF_VARS=") {
                components.ovmf_vars = Some(path);
            }
        }

        // Check for TPM
        if trimmed.starts_with("TPM_DIR=") {
            if let Some(path) = extract_quoted_value(trimmed, "TPM_DIR=") {
                components.tpm_dir = Some(path);
            }
            components.has_tpm = true;
        }
        if trimmed.contains("-tpmdev") || trimmed.contains("swtpm") {
            components.has_tpm = true;
        }

        // Check for UEFI
        if trimmed.contains("OVMF") || trimmed.contains("pflash") {
            components.has_uefi = true;
        }

        // Check for SMBIOS_OPTS (may be multi-line array)
        if trimmed.starts_with("SMBIOS_OPTS=(") {
            // Multi-line array - collect until closing )
            let mut smbios_block = String::new();
            smbios_block.push_str(lines[i]);
            smbios_block.push('\n');

            // Check if array closes on same line
            if !trimmed.ends_with(')') || trimmed == "SMBIOS_OPTS=(" {
                i += 1;
                while i < lines.len() {
                    smbios_block.push_str(lines[i]);
                    smbios_block.push('\n');
                    if lines[i].trim().ends_with(')') {
                        break;
                    }
                    i += 1;
                }
            }
            components.smbios_opts = Some(smbios_block);
        } else if trimmed.starts_with("SMBIOS_OPTS=") {
            // Single-line assignment
            components.smbios_opts = Some(trimmed.to_string());
        }

        i += 1;
    }

    components
}

fn line_closes_shell_array(line: &str) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Quote {
        None,
        Single,
        Double,
    }

    let line = line.trim_end();
    let mut quote = Quote::None;
    let mut escaped = false;
    let mut close_idx = None;

    for (idx, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }

        match quote {
            Quote::None => match c {
                '\\' => escaped = true,
                '\'' => quote = Quote::Single,
                '"' => quote = Quote::Double,
                ')' => close_idx = Some(idx),
                _ => {}
            },
            Quote::Single => {
                if c == '\'' {
                    quote = Quote::None;
                }
            }
            Quote::Double => match c {
                '\\' => escaped = true,
                '"' => quote = Quote::None,
                _ => {}
            },
        }
    }

    if quote != Quote::None {
        return false;
    }

    let Some(close_idx) = close_idx else {
        return false;
    };
    let trailing = line[close_idx + 1..].trim();
    trailing.is_empty() || trailing.starts_with('#')
}

/// Extract a quoted value from a variable assignment
fn extract_quoted_value(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?;
    let rest = rest.trim();
    if rest.starts_with('"') && rest.len() > 1 {
        let end = rest[1..].find('"').map(|i| i + 1)?;
        Some(rest[1..end].to_string())
    } else if rest.starts_with('\'') && rest.len() > 1 {
        let end = rest[1..].find('\'').map(|i| i + 1)?;
        Some(rest[1..end].to_string())
    } else {
        Some(rest.split_whitespace().next()?.to_string())
    }
}

/// The start and restore scripts run as root, so every value written into
/// them is checked first. PCI addresses, the driver module and the display
/// manager unit come from sysfs/systemd detection or a saved config file;
/// none of them may contain anything but the expected characters.
fn validate_single_gpu_inputs(config: &SingleGpuConfig) -> Result<()> {
    use crate::hardware::is_valid_pci_address;
    use crate::vm::create::is_safe_token;

    if !is_valid_pci_address(&config.gpu.address) {
        anyhow::bail!("Malformed GPU PCI address {:?}", config.gpu.address);
    }
    if let Some(audio) = &config.audio {
        if !is_valid_pci_address(&audio.address) {
            anyhow::bail!("Malformed audio PCI address {:?}", audio.address);
        }
    }
    let driver = config.original_driver.module_name();
    if !is_safe_token(driver, "_-", 64) {
        anyhow::bail!("Unsafe GPU driver module name {:?}", driver);
    }
    let dm = config.display_manager.service_name();
    if !is_safe_token(dm, "_-.@", 64) {
        anyhow::bail!("Unsafe display manager service name {:?}", dm);
    }
    if let Some(rom) = config.gpu_rom.as_deref().filter(|r| !r.is_empty()) {
        // The ROM path sits inside a double-quoted QEMU option list.
        if !rom.starts_with('/')
            || rom
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '$' | '`' | '\\' | ','))
        {
            anyhow::bail!(
                "vBIOS ROM path {:?} must be absolute and must not contain \
                 quotes, commas, '$', backticks or backslashes",
                rom
            );
        }
    }
    Ok(())
}

/// Generate all single GPU passthrough scripts for a VM
pub fn generate_single_gpu_scripts(
    vm: &DiscoveredVm,
    config: &SingleGpuConfig,
) -> Result<GeneratedScripts> {
    validate_single_gpu_inputs(config)?;
    let vm_dir = &vm.path;

    // Save the config so it can be loaded later for regeneration
    crate::hardware::save_config(vm_dir, config)
        .with_context(|| "Failed to save single-GPU config")?;

    // Generate the start script
    let start_content = generate_start_script(vm, config)?;
    let start_path = vm_dir.join("single-gpu-start.sh");
    write_executable_script(&start_path, &start_content)?;

    // Generate the restore script
    let restore_content = generate_restore_script(vm, config);
    let restore_path = vm_dir.join("single-gpu-restore.sh");
    write_executable_script(&restore_path, &restore_content)?;

    // Note: System setup (VFIO modules, initramfs) is done once via Settings,
    // not per-VM. The setup functionality is in run_system_setup().

    Ok(GeneratedScripts {
        start_script: start_path,
        restore_script: restore_path,
    })
}

/// Write a script file and make it executable
fn write_executable_script(path: &Path, content: &str) -> Result<()> {
    fs::write(path, content).with_context(|| format!("Failed to write script: {:?}", path))?;

    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;

    Ok(())
}

/// Generate the main start script
fn generate_start_script(vm: &DiscoveredVm, config: &SingleGpuConfig) -> Result<String> {
    let gpu_addr = &config.gpu.address;
    let audio_addr = config
        .audio
        .as_ref()
        .map(|a| a.address.as_str())
        .unwrap_or("");
    let original_driver = config.original_driver.module_name();
    let display_manager = config.display_manager.service_name();
    // Both land inside double-quoted strings in a script run as root.
    let vm_dir = crate::vm::create::dq_escape(&vm.path.display().to_string());
    let vm_name = crate::vm::create::dq_escape(&vm.display_name());

    // Read and parse the launch script
    let launch_script = fs::read_to_string(&vm.launch_script)
        .with_context(|| format!("Failed to read launch script: {:?}", vm.launch_script))?;
    let components = parse_launch_script(&launch_script);

    // Get dependent modules to unload
    let modules_to_unload = config.original_driver.dependent_modules();
    let unload_modules_cmd = if !modules_to_unload.is_empty() {
        modules_to_unload
            .iter()
            .map(|m| format!("    modprobe -r {} 2>/dev/null || true", m))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        "    # No additional modules to unload".to_string()
    };

    // Load USB passthrough from launch.sh
    let usb_devices = load_usb_passthrough(vm);
    let usb_passthrough_args = generate_usb_passthrough_args(&usb_devices);

    // Load PCI passthrough from launch.sh (network cards, USB controllers, etc.)
    let pci_passthrough_args = load_pci_passthrough(vm);

    // Extract extra PCI addresses for binding (NICs, USB controllers, NVMe, etc.)
    let extra_pci_addrs =
        filter_bindable_pci_addresses(extract_pci_addresses(&pci_passthrough_args));
    let extra_pci_addrs_str = if extra_pci_addrs.is_empty() {
        "EXTRA_PCI_ADDRS=()".to_string()
    } else {
        format!(
            "EXTRA_PCI_ADDRS=({})",
            extra_pci_addrs
                .iter()
                .map(|a| format!("\"{}\"", a))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };

    // Build QEMU command from existing launch.sh
    let qemu_command = extract_qemu_command_for_passthrough(
        vm,
        config,
        &components,
        &usb_passthrough_args,
        &pci_passthrough_args,
    )?;

    // Extra header warning for integrated GPUs (APUs), the riskiest case (#61)
    let apu_warning = if config.gpu.is_integrated_gpu() {
        r#"#
# WARNING: This GPU appears to be an integrated GPU (APU). APU passthrough is
# best-effort: it may fail, hang, or power off the host, and guest video
# requires a vBIOS extracted from THIS machine's own BIOS image (issue #61).
"#
    } else {
        ""
    };

    // Generate variable definitions
    let variable_defs = generate_variable_definitions(vm, &components);

    // Generate TPM functions if TPM is enabled
    let tpm_functions = if components.has_tpm {
        generate_tpm_functions(&components)
    } else {
        String::new()
    };

    // Generate TPM start call
    let tpm_start = if components.has_tpm {
        r#"
# Start TPM emulator
start_tpm
"#
        .to_string()
    } else {
        String::new()
    };

    // Generate cleanup for NVIDIA module loading
    let nvidia_module_load = if original_driver == "nvidia" {
        r#"
    # Load NVIDIA modules in dependency order
    modprobe nvidia 2>/dev/null || true
    sleep 1
    modprobe nvidia_modeset 2>/dev/null || true
    sleep 0.5
    modprobe nvidia_drm 2>/dev/null || true
    modprobe nvidia_uvm 2>/dev/null || true
    sleep 1"#
            .to_string()
    } else {
        format!(
            r#"
    modprobe "{}" 2>/dev/null || true
    sleep 1"#,
            original_driver
        )
    };

    let script = format!(
        r#"#!/usr/bin/env bash
# Single GPU Passthrough Start Script
# Generated by vm-curator for: {vm_name}
#
# This script must be run from a TTY (Ctrl+Alt+F3), not from a graphical terminal.
# It will stop your display manager, pass your GPU to the VM, and restore
# the display when the VM exits.
#
# For single-GPU passthrough, the VM's display goes directly to physical monitors.
#
# AMD GPUs frequently produce NO video in the guest unless a clean vBIOS ROM is
# supplied via romfile= (set it in the Single GPU Setup screen with [r]).
# Integrated (APU) GPUs are often unsupported for passthrough. See issue #44.
{apu_warning}
set -e

# ============================================================================
# Configuration
# ============================================================================
VM_DIR="{vm_dir}"
VM_NAME="{vm_name}"
GPU_ADDR="{gpu_addr}"
AUDIO_ADDR="{audio_addr}"
ORIGINAL_DRIVER="{original_driver}"
DISPLAY_MANAGER="{display_manager}"
{extra_pci_addrs}
{variable_defs}
# ============================================================================
# Safety Checks
# ============================================================================

# Must run as root or with sudo
if [[ $EUID -ne 0 ]]; then
    echo "This script must be run as root (use sudo)"
    exit 1
fi

# Must run from TTY, not graphical terminal
if [[ -n "$DISPLAY" ]] || [[ -n "$WAYLAND_DISPLAY" ]]; then
    echo "ERROR: This script must be run from a TTY (Ctrl+Alt+F3), not a graphical terminal"
    echo ""
    echo "Instructions:"
    echo "  1. Press Ctrl+Alt+F3 to switch to TTY3"
    echo "  2. Log in with your username"
    echo "  3. Run: sudo $0"
    exit 1
fi

# Check that VFIO modules are available
if ! modinfo vfio_pci &>/dev/null; then
    echo "ERROR: vfio_pci module not available"
    echo "Run System Setup from vm-curator Settings > Single GPU Passthrough"
    exit 1
fi
{tpm_functions}
# ============================================================================
# Cleanup Function
# ============================================================================

# Return the GPU to its original driver via PCI remove+rescan
rebind_gpu() {{
    # Unbind from vfio-pci using PCI remove+rescan pattern
    if [[ -e "/sys/bus/pci/devices/$GPU_ADDR" ]]; then
        echo "Removing GPU from PCI bus..."
        echo 1 > /sys/bus/pci/devices/$GPU_ADDR/remove 2>/dev/null || true
    fi
    if [[ -n "$AUDIO_ADDR" ]] && [[ -e "/sys/bus/pci/devices/$AUDIO_ADDR" ]]; then
        echo 1 > /sys/bus/pci/devices/$AUDIO_ADDR/remove 2>/dev/null || true
    fi

    # Remove extra PCI devices from bus (will be re-bound on rescan)
    for addr in "${{EXTRA_PCI_ADDRS[@]}}"; do
        if [[ -e "/sys/bus/pci/devices/$addr" ]]; then
            echo 1 > /sys/bus/pci/devices/$addr/remove 2>/dev/null || true
        fi
    done
    sleep 2

    # Rescan PCI bus
    echo "Rescanning PCI bus..."
    echo 1 > /sys/bus/pci/rescan
    sleep 3

    # Unload VFIO modules
    modprobe -r vfio_pci 2>/dev/null || true
    modprobe -r vfio_iommu_type1 2>/dev/null || true
    modprobe -r vfio 2>/dev/null || true
    sleep 1
{nvidia_module_load}

    # Manual bind fallback if GPU doesn't auto-bind
    if [[ -e "/sys/bus/pci/devices/$GPU_ADDR" ]] && [[ ! -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
        echo "Manual bind to $ORIGINAL_DRIVER..."
        echo "$GPU_ADDR" > /sys/bus/pci/drivers/$ORIGINAL_DRIVER/bind 2>/dev/null || true
    fi
}}

cleanup() {{
    local exit_code=$?
    echo ""
    echo "Cleaning up and restoring display..."

    # Kill any lingering QEMU processes for this VM
    pkill -f "qemu.*$VM_NAME" 2>/dev/null || true
{tpm_cleanup}
    # If the GPU never left its original driver (the abort path), skip the
    # PCI remove/rescan teardown — removing an in-use GPU from the bus risks
    # the same hard hang we are avoiding (issue #61).
    gpu_driver=""
    if [[ -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
        gpu_driver=$(basename "$(readlink "/sys/bus/pci/devices/$GPU_ADDR/driver")")
    fi

    if [[ "$gpu_driver" == "$ORIGINAL_DRIVER" ]]; then
        echo "GPU is still bound to $ORIGINAL_DRIVER; skipping PCI rebind."
    else
        rebind_gpu
    fi

    # Reattach the EFI framebuffer and virtual consoles (issue #61)
    echo "efi-framebuffer.0" > /sys/bus/platform/drivers/efi-framebuffer/bind 2>/dev/null || true
    for vtcon in /sys/class/vtconsole/vtcon*; do
        if grep -q "frame buffer" "$vtcon/name" 2>/dev/null; then
            echo 1 > "$vtcon/bind" 2>/dev/null || true
        fi
    done

    # Restart display manager
    echo "Starting display manager..."
    systemctl start "$DISPLAY_MANAGER" 2>/dev/null || true

    echo "Display restored."
    exit $exit_code
}}

trap cleanup EXIT INT TERM

# ============================================================================
# Stop Display Manager
# ============================================================================

echo "Stopping display manager ($DISPLAY_MANAGER)..."
systemctl stop "$DISPLAY_MANAGER"

# Wait until the service actually stops — logind needs time to tear down the
# greeter session and release its DRM devices; a fixed sleep is often not
# enough on GNOME/Wayland (issue #64).
for _ in $(seq 1 15); do
    if ! systemctl is-active --quiet "$DISPLAY_MANAGER"; then
        break
    fi
    sleep 1
done
sleep 1

# For NVIDIA, stop persistence daemon
if [[ "$ORIGINAL_DRIVER" == "nvidia" ]]; then
    systemctl stop nvidia-persistenced 2>/dev/null || true
    sleep 1
fi

# ============================================================================
# Unload GPU Driver
# ============================================================================

echo "Stopping processes using the GPU..."

# The display manager is stopped, but its X/Wayland server can outlive the
# unit by a few seconds (SDDM's Xorg still holds /dev/nvidia* after
# `systemctl stop sddm` reports done, issue #92). Give it a moment to exit
# on its own before killing — a clean exit releases the GPU faster than
# SIGKILL followed by the kernel tearing down its fds.
# (pgrep/pkill match the process name case-sensitively: it is `Hyprland`.)
display_procs='Xorg|Xwayland|gnome-shell|kwin_wayland|plasmashell|sway|Hyprland|niri'
for _ in $(seq 1 10); do
    if ! pgrep -x "$display_procs" >/dev/null 2>&1; then
        break
    fi
    sleep 1
done

# Kill well-known compositors still around...
for proc in Xorg Xwayland gnome-shell kwin_wayland plasmashell sway Hyprland niri; do
    pkill -9 -x "$proc" 2>/dev/null || true
done
sleep 2

# ...then sweep anything still holding a GPU device node — greeter workers,
# pipewire/wireplumber, lingering Xwayland, ROCm/compute users, CUDA apps.
# Any open fd on /dev/dri, /dev/kfd or /dev/nvidia* keeps the GPU driver's
# refcount up and makes the module unload below fail (issues #64, #75, #92).
# Escalate gently: wait, then SIGTERM, then SIGKILL.
gpu_nodes=(/dev/dri/*)
[[ -e /dev/kfd ]] && gpu_nodes+=(/dev/kfd)
for node in /dev/nvidia[0-9]* /dev/nvidiactl /dev/nvidia-modeset /dev/nvidia-uvm; do
    [[ -c "$node" ]] && gpu_nodes+=("$node")
done
if command -v fuser >/dev/null 2>&1; then
    for attempt in $(seq 1 8); do
        if ! fuser -s "${{gpu_nodes[@]}}" 2>/dev/null; then
            break
        fi
        if [[ $attempt -eq 3 ]]; then
            echo "Asking processes holding GPU device nodes to exit..."
            fuser -k -TERM "${{gpu_nodes[@]}}" 2>/dev/null || true
        elif [[ $attempt -ge 6 ]]; then
            echo "Force-killing processes still holding GPU device nodes..."
            fuser -k -KILL "${{gpu_nodes[@]}}" 2>/dev/null || true
        fi
        sleep 1
    done
fi

# Detach virtual consoles from the GPU framebuffer. Unloading the GPU driver
# while fbcon still renders the active TTY through it can hard-hang or even
# power off the machine — especially on AMD APUs (issue #61).
echo "Detaching virtual consoles from GPU framebuffer..."
for vtcon in /sys/class/vtconsole/vtcon*; do
    if grep -q "frame buffer" "$vtcon/name" 2>/dev/null; then
        echo 0 > "$vtcon/bind" 2>/dev/null || true
    fi
done

# Unbind the generic EFI/simple framebuffer if still present
echo "efi-framebuffer.0" > /sys/bus/platform/drivers/efi-framebuffer/unbind 2>/dev/null || true
echo "simple-framebuffer.0" > /sys/bus/platform/drivers/simple-framebuffer/unbind 2>/dev/null || true
sleep 1

# Release the GPU's audio sibling functions (e.g. the HDMI-audio codec on
# function .1) from their drivers. A bound snd_hda_intel keeps the GPU's
# power/refcount chain busy and blocks the driver unload, especially on
# APUs (issue #64). Only audio-class functions (0x0401/0x0403) are touched:
# APU slots also carry USB controllers, and the GPU itself is never unbound.
gpu_slot="${{GPU_ADDR%.*}}"
for dev in /sys/bus/pci/devices/"$gpu_slot".*; do
    addr=$(basename "$dev")
    if [[ "$addr" == "$GPU_ADDR" ]] || [[ ! -e "$dev/driver" ]]; then
        continue
    fi
    class=$(cat "$dev/class" 2>/dev/null || echo "")
    case "$class" in
        0x0401*|0x0403*) ;;
        *) continue ;;
    esac
    drv=$(basename "$(readlink "$dev/driver")")
    if [[ "$drv" != "vfio-pci" ]]; then
        echo "Releasing GPU audio function $addr from $drv..."
        echo "$addr" > "$dev/driver/unbind" 2>/dev/null || true
    fi
done

# Unload driver modules. Late holders (logind, user services) can take a
# moment to let go, so retry before giving up (issue #64).
echo "Unloading GPU driver modules..."
for _ in $(seq 1 5); do
{unload_modules_cmd}
    if [[ ! -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
        break
    fi
    drv=$(basename "$(readlink "/sys/bus/pci/devices/$GPU_ADDR/driver")")
    if [[ "$drv" == "vfio-pci" ]]; then
        break
    fi
    sleep 2
done

# Last resort, opt-in ONLY: release the device from its driver without
# unloading the module. Standard passthrough tooling uses this unbind and it
# does not care about the module refcount — but on some AMD APUs it has
# hard-hung or even powered off the machine (issue #61), so it never runs
# unless explicitly requested:
#   sudo VMC_APU_FORCE_UNBIND=1 <this script>
if [[ "${{VMC_APU_FORCE_UNBIND:-0}}" == "1" ]] && [[ -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
    drv=$(basename "$(readlink "/sys/bus/pci/devices/$GPU_ADDR/driver")")
    if [[ "$drv" != "vfio-pci" ]]; then
        echo "WARNING: VMC_APU_FORCE_UNBIND=1 — attempting device unbind from '$drv'."
        echo "WARNING: on some machines (esp. AMD APUs) this can hard-hang or power off."
        echo "$GPU_ADDR" > "/sys/bus/pci/devices/$GPU_ADDR/driver/unbind" 2>/dev/null || true
        sleep 3
    fi
fi

# The GPU driver must have released the device by now. Force-unbinding a
# driver that is still in use can hard-hang or power off the machine
# (issue #61), so abort gracefully instead — the cleanup trap restores
# the display.
if [[ -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
    current_driver=$(basename "$(readlink "/sys/bus/pci/devices/$GPU_ADDR/driver")")
    if [[ "$current_driver" != "vfio-pci" ]]; then
        echo "ERROR: GPU is still bound to '$current_driver' — driver did not unload."
        echo "Something is still using the GPU. Aborting and restoring the display."
        echo ""
        echo "―― Diagnostics (please include these in bug reports) ――"
        echo "Module usage:"
        lsmod | head -n 1
        lsmod | grep -E "^($ORIGINAL_DRIVER|drm|snd_hda_intel) " || true
        # Scan /proc directly rather than trusting fuser alone: it misses
        # processes in other mount namespaces (flatpak, containers) (#75).
        echo "Processes with GPU device file descriptors (all namespaces):"
        for fdlink in /proc/[0-9]*/fd/*; do
            tgt=$(readlink "$fdlink" 2>/dev/null) || continue
            case "$tgt" in
                /dev/dri/*|/dev/kfd|/dev/nvidia*)
                    pid="${{fdlink#/proc/}}"; pid="${{pid%%/*}}"
                    echo "  pid $pid ($(cat /proc/$pid/comm 2>/dev/null)): $tgt"
                    ;;
            esac
        done
        # Framebuffer/console state: a still-attached fbcon is a classic
        # invisible refcount holder on APUs (#75).
        echo "Framebuffers:"
        for fb in /sys/class/graphics/fb*; do
            [[ -e "$fb" ]] && echo "  $(basename "$fb"): $(cat "$fb/name" 2>/dev/null)"
        done
        echo "Virtual console binds (1 = still attached):"
        for vtcon in /sys/class/vtconsole/vtcon*; do
            [[ -e "$vtcon" ]] && echo "  $(basename "$vtcon") bind=$(cat "$vtcon/bind" 2>/dev/null): $(cat "$vtcon/name" 2>/dev/null)"
        done
        echo "――――――――――――――――――――――――――――――――――――――"
        echo ""
        echo "If the diagnostics show no holders, the platform is keeping an"
        echo "internal reference (common on AMD APUs). As a last resort you can"
        echo "retry with device unbind instead of module unload:"
        echo "  sudo VMC_APU_FORCE_UNBIND=1 $0"
        echo "WARNING: on some APUs that can hang or power off the machine."
        exit 1
    fi
fi

if [[ -n "$AUDIO_ADDR" ]] && [[ -e "/sys/bus/pci/devices/$AUDIO_ADDR/driver" ]]; then
    current_driver=$(basename $(readlink /sys/bus/pci/devices/$AUDIO_ADDR/driver))
    if [[ "$current_driver" != "vfio-pci" ]]; then
        echo "$AUDIO_ADDR" > /sys/bus/pci/drivers/$current_driver/unbind 2>/dev/null || true
    fi
fi

# ============================================================================
# Bind to VFIO
# ============================================================================

echo "Binding GPU to vfio-pci..."

modprobe vfio_pci

# Set driver override and bind
echo "vfio-pci" > /sys/bus/pci/devices/$GPU_ADDR/driver_override
echo "$GPU_ADDR" > /sys/bus/pci/drivers/vfio-pci/bind

if [[ -n "$AUDIO_ADDR" ]]; then
    echo "vfio-pci" > /sys/bus/pci/devices/$AUDIO_ADDR/driver_override
    echo "$AUDIO_ADDR" > /sys/bus/pci/drivers/vfio-pci/bind
fi

# Bind extra PCI devices (network cards, USB controllers, NVMe, etc.)
for addr in "${{EXTRA_PCI_ADDRS[@]}}"; do
    echo "Binding $addr to vfio-pci..."
    # Unbind from current driver if bound
    if [[ -e "/sys/bus/pci/devices/$addr/driver" ]]; then
        current_driver=$(basename $(readlink /sys/bus/pci/devices/$addr/driver))
        if [[ "$current_driver" != "vfio-pci" ]]; then
            echo "$addr" > /sys/bus/pci/drivers/$current_driver/unbind 2>/dev/null || true
        fi
    fi
    echo "vfio-pci" > /sys/bus/pci/devices/$addr/driver_override
    echo "$addr" > /sys/bus/pci/drivers/vfio-pci/bind
done

# Verify binding
if [[ ! -e "/sys/bus/pci/drivers/vfio-pci/$GPU_ADDR" ]]; then
    echo "ERROR: Failed to bind GPU to vfio-pci"
    exit 1
fi

echo "GPU successfully bound to vfio-pci"
{tpm_start}
# ============================================================================
# Start VM
# ============================================================================

echo ""
echo "============================================"
echo "Starting VM: $VM_NAME"
echo "============================================"
echo "Note: Display will appear on your physical monitor(s)"
echo ""

# Run QEMU (no 'exec' so cleanup trap runs)
cd "$VM_DIR"
{qemu_command}

echo ""
echo "VM has exited."
# Cleanup will run via trap
"#,
        vm_name = vm_name,
        vm_dir = vm_dir,
        gpu_addr = gpu_addr,
        audio_addr = audio_addr,
        original_driver = original_driver,
        display_manager = display_manager,
        extra_pci_addrs = extra_pci_addrs_str,
        variable_defs = variable_defs,
        apu_warning = apu_warning,
        tpm_functions = tpm_functions,
        tpm_cleanup = if components.has_tpm {
            r#"
    # Kill TPM emulator
    if [[ -n "$TPM_DIR" ]]; then
        pkill -f "swtpm.*$TPM_DIR" 2>/dev/null || true
    fi
"#
        } else {
            ""
        },
        nvidia_module_load = nvidia_module_load,
        unload_modules_cmd = unload_modules_cmd,
        tpm_start = tpm_start,
        qemu_command = qemu_command,
    );

    Ok(script)
}

/// Generate variable definitions from launch.sh components
fn generate_variable_definitions(vm: &DiscoveredVm, components: &LaunchScriptComponents) -> String {
    let mut vars = Vec::new();

    // Add disk variable
    if let Some(ref disk_var) = components.disk_var {
        vars.push(disk_var.clone());
    } else if let Some(disk) = vm.config.primary_disk() {
        vars.push(format!(
            "DISK=\"{}\"",
            crate::vm::create::dq_escape(&disk.path.display().to_string())
        ));
    }

    // Note: ISO variable intentionally NOT included - single-GPU passthrough is for
    // running installed VMs, not installation. Use standard launch.sh for installation.

    // Add OVMF paths if UEFI
    if components.has_uefi {
        if let Some(ref ovmf_code) = components.ovmf_code {
            vars.push(format!("OVMF_CODE=\"{}\"", ovmf_code));
        }
        if let Some(ref ovmf_vars) = components.ovmf_vars {
            vars.push(format!("OVMF_VARS=\"{}\"", ovmf_vars));
        }
    }

    // Add TPM directory if TPM enabled
    if components.has_tpm {
        if let Some(ref tpm_dir) = components.tpm_dir {
            vars.push(format!("TPM_DIR=\"{}\"", tpm_dir));
        } else {
            vars.push(format!(
                "TPM_DIR=\"{}/tpm\"",
                crate::vm::create::dq_escape(&vm.path.display().to_string())
            ));
        }
    }

    // Add SMBIOS opts if present
    if let Some(ref smbios) = components.smbios_opts {
        vars.push(smbios.clone());
    }

    // Add shared folder args if present.
    if let Some(ref shared_folders) = components.shared_folders_args {
        vars.push(shared_folders.trim_end().to_string());
    }

    if vars.is_empty() {
        String::new()
    } else {
        vars.join("\n") + "\n"
    }
}

fn shared_folders_args_ref(components: &LaunchScriptComponents) -> Option<&'static str> {
    let args = components.shared_folders_args.as_deref()?;
    if args.trim_start().starts_with("SHARED_FOLDERS_ARGS=(") {
        Some(r#""${SHARED_FOLDERS_ARGS[@]}""#)
    } else {
        Some("$SHARED_FOLDERS_ARGS")
    }
}

/// Generate TPM initialization and start functions
fn generate_tpm_functions(components: &LaunchScriptComponents) -> String {
    let tpm_dir = components.tpm_dir.as_deref().unwrap_or("$VM_DIR/tpm");

    format!(
        r#"
# ============================================================================
# TPM Functions
# ============================================================================

init_tpm() {{
    if [[ ! -d "{tpm_dir}" ]]; then
        echo "Initializing TPM state directory..."
        mkdir -p "{tpm_dir}"

        # Ensure a per-user swtpm CA config exists so EK/platform certificate
        # creation does not require write access to /var/lib/swtpm-localca
        # (issue #42). skip-if-exist never clobbers an existing user config.
        if [[ ! -f "$HOME/.config/swtpm-localca.conf" ]]; then
            swtpm_setup --create-config-files skip-if-exist 2>/dev/null || true
        fi

        # Try a full setup with certificates; fall back to a certificate-less
        # setup if cert creation still fails (Windows 11 detects TPM 2.0 without
        # an EK certificate).
        if ! swtpm_setup --tpmstate "{tpm_dir}" --tpm2 \
            --create-ek-cert --create-platform-cert \
            --allow-signing --decryption --overwrite 2>/dev/null; then
            echo "swtpm certificate creation failed; retrying without certificates..."
            swtpm_setup --tpmstate "{tpm_dir}" --tpm2 --overwrite
        fi
    fi
}}

start_tpm() {{
    init_tpm
    echo "Starting TPM emulator..."
    swtpm socket \
        --tpmstate dir="{tpm_dir}" \
        --ctrl type=unixio,path="{tpm_dir}/swtpm-sock" \
        --tpm2 \
        --daemon
    sleep 1
}}
"#,
        tpm_dir = tpm_dir
    )
}

/// Extract PCI addresses from passthrough args (e.g., "-device vfio-pci,host=0000:47:00.0")
fn extract_pci_addresses(pci_args: &[String]) -> Vec<String> {
    pci_args
        .iter()
        .filter_map(|arg| {
            // Format: "-device vfio-pci,host=0000:XX:XX.X"
            arg.split("host=")
                .nth(1)
                .map(|s| s.split([',', ' ']).next().unwrap_or(s).to_string())
        })
        // Parsed back out of launch.sh and bound to vfio-pci as root.
        .filter(|addr| crate::hardware::is_valid_pci_address(addr))
        .collect()
}

/// Drop PCI addresses that must never be bound to vfio-pci — host/PCI bridges and
/// other infrastructure devices. The host bridge (`0000:00:00.0`) in particular
/// makes the kernel reject the bind with "Invalid argument", which aborts the
/// passthrough script and can leave the machine without a display (#58).
///
/// Addresses are classified against the live PCI enumeration; the host bridge is
/// dropped unconditionally as a safety net in case enumeration is unavailable.
fn filter_bindable_pci_addresses(addrs: Vec<String>) -> Vec<String> {
    let devices = crate::hardware::enumerate_pci_devices().unwrap_or_default();
    addrs
        .into_iter()
        .filter(|addr| {
            if addr == "0000:00:00.0" {
                return false;
            }
            match devices.iter().find(|d| &d.address == addr) {
                Some(dev) => !dev.is_infrastructure(),
                None => true,
            }
        })
        .collect()
}

/// Build the `-device vfio-pci` argument for the passed-through GPU, adding a
/// `romfile=` when a vBIOS ROM is configured. Supplying a clean vBIOS is commonly
/// required for AMD single-GPU passthrough to produce any video output (#44).
fn gpu_passthrough_device(config: &SingleGpuConfig) -> String {
    match &config.gpu_rom {
        Some(rom) if !rom.is_empty() => format!(
            "-device vfio-pci,host={},multifunction=on,romfile=\"{}\"",
            config.gpu.address, rom
        ),
        _ => format!(
            "-device vfio-pci,host={},multifunction=on",
            config.gpu.address
        ),
    }
}

/// Generate USB passthrough arguments
fn generate_usb_passthrough_args(devices: &[crate::vm::UsbPassthrough]) -> String {
    if devices.is_empty() {
        return String::new();
    }

    let mut args = vec!["-usb".to_string()];

    // Check if any USB 3.0 devices are present
    let has_usb3 = devices.iter().any(|d| d.is_usb3());

    // Add xHCI controller if USB 3.0 devices are present
    if has_usb3 {
        args.push("-device qemu-xhci,id=xhci,p2=8,p3=8".to_string());
    }

    // Add each USB device, attaching USB 3.0 devices to xHCI controller
    for dev in devices {
        if dev.is_usb3() {
            args.push(format!(
                "-device usb-host,bus=xhci.0,vendorid=0x{:04x},productid=0x{:04x}",
                dev.vendor_id, dev.product_id
            ));
        } else {
            args.push(format!(
                "-device usb-host,vendorid=0x{:04x},productid=0x{:04x}",
                dev.vendor_id, dev.product_id
            ));
        }
    }
    args.join(" \\\n    ")
}

/// Generate the emergency restore script
fn generate_restore_script(vm: &DiscoveredVm, config: &SingleGpuConfig) -> String {
    let gpu_addr = &config.gpu.address;
    let audio_addr = config
        .audio
        .as_ref()
        .map(|a| a.address.as_str())
        .unwrap_or("");
    let original_driver = config.original_driver.module_name();
    let display_manager = config.display_manager.service_name();
    let vm_name = crate::vm::create::dq_escape(&vm.display_name());
    let vm_dir = crate::vm::create::dq_escape(&vm.path.display().to_string());

    // Check if TPM is used
    let launch_script = fs::read_to_string(&vm.launch_script).unwrap_or_default();
    let components = parse_launch_script(&launch_script);

    // Load PCI passthrough for extra devices
    let pci_passthrough_args = load_pci_passthrough(vm);
    let extra_pci_addrs =
        filter_bindable_pci_addresses(extract_pci_addresses(&pci_passthrough_args));
    let extra_pci_addrs_str = if extra_pci_addrs.is_empty() {
        "EXTRA_PCI_ADDRS=()".to_string()
    } else {
        format!(
            "EXTRA_PCI_ADDRS=({})",
            extra_pci_addrs
                .iter()
                .map(|a| format!("\"{}\"", a))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };

    let tpm_cleanup = if components.has_tpm {
        let tpm_dir = components.tpm_dir.as_deref().unwrap_or("$VM_DIR/tpm");
        format!(
            r#"
# Kill TPM emulator if running
TPM_DIR="{tpm_dir}"
pkill -f "swtpm.*$TPM_DIR" 2>/dev/null || true
"#,
            tpm_dir = tpm_dir
        )
    } else {
        String::new()
    };

    let nvidia_module_load = if original_driver == "nvidia" {
        r#"
    # Load NVIDIA modules in dependency order
    echo "Loading NVIDIA modules..."
    modprobe nvidia 2>/dev/null || true
    sleep 1
    modprobe nvidia_modeset 2>/dev/null || true
    sleep 0.5
    modprobe nvidia_drm 2>/dev/null || true
    modprobe nvidia_uvm 2>/dev/null || true
    sleep 1"#
            .to_string()
    } else {
        format!(
            r#"
    echo "Loading {} driver..."
    modprobe "{}" 2>/dev/null || true
    sleep 2"#,
            original_driver, original_driver
        )
    };

    format!(
        r#"#!/usr/bin/env bash
# Single GPU Passthrough Restore Script
# Generated by vm-curator for: {vm_name}
#
# Use this script to restore your display if something goes wrong.
# Can be run from SSH or a recovery boot.

set -e

VM_DIR="{vm_dir}"
VM_NAME="{vm_name}"
GPU_ADDR="{gpu_addr}"
AUDIO_ADDR="{audio_addr}"
ORIGINAL_DRIVER="{original_driver}"
DISPLAY_MANAGER="{display_manager}"
{extra_pci_addrs}

# Must run as root
if [[ $EUID -ne 0 ]]; then
    echo "This script must be run as root (use sudo)"
    exit 1
fi

echo "Restoring display..."

# Kill any lingering QEMU processes
echo "Killing any QEMU processes..."
pkill -f "qemu.*$VM_NAME" 2>/dev/null || true
{tpm_cleanup}
# Remove and rescan PCI devices (more reliable than unbind)
echo "Removing GPU from PCI bus..."
if [[ -e "/sys/bus/pci/devices/$GPU_ADDR" ]]; then
    echo 1 > /sys/bus/pci/devices/$GPU_ADDR/remove 2>/dev/null || true
fi
if [[ -n "$AUDIO_ADDR" ]] && [[ -e "/sys/bus/pci/devices/$AUDIO_ADDR" ]]; then
    echo 1 > /sys/bus/pci/devices/$AUDIO_ADDR/remove 2>/dev/null || true
fi

# Remove extra PCI devices from bus (will be re-bound on rescan)
for addr in "${{EXTRA_PCI_ADDRS[@]}}"; do
    if [[ -e "/sys/bus/pci/devices/$addr" ]]; then
        echo "Removing $addr from PCI bus..."
        echo 1 > /sys/bus/pci/devices/$addr/remove 2>/dev/null || true
    fi
done
sleep 2

# Rescan PCI bus
echo "Rescanning PCI bus..."
echo 1 > /sys/bus/pci/rescan
sleep 3

# Unload VFIO modules
echo "Unloading VFIO modules..."
modprobe -r vfio_pci 2>/dev/null || true
modprobe -r vfio_iommu_type1 2>/dev/null || true
modprobe -r vfio 2>/dev/null || true
sleep 1

# Load original driver
if [[ -n "$ORIGINAL_DRIVER" ]] && [[ "$ORIGINAL_DRIVER" != "vfio-pci" ]]; then
{nvidia_module_load}

    # Manual bind fallback if GPU doesn't auto-bind
    if [[ -e "/sys/bus/pci/devices/$GPU_ADDR" ]] && [[ ! -e "/sys/bus/pci/devices/$GPU_ADDR/driver" ]]; then
        echo "Manual bind to $ORIGINAL_DRIVER..."
        echo "$GPU_ADDR" > /sys/bus/pci/drivers/$ORIGINAL_DRIVER/bind 2>/dev/null || true
    fi
fi

# Reattach the EFI framebuffer and virtual consoles (issue #61)
echo "efi-framebuffer.0" > /sys/bus/platform/drivers/efi-framebuffer/bind 2>/dev/null || true
for vtcon in /sys/class/vtconsole/vtcon*; do
    if grep -q "frame buffer" "$vtcon/name" 2>/dev/null; then
        echo 1 > "$vtcon/bind" 2>/dev/null || true
    fi
done

# Restart display manager
echo "Starting display manager..."
systemctl start "$DISPLAY_MANAGER" 2>/dev/null || true

echo ""
echo "Restore complete!"
echo "If display still doesn't work, try rebooting."
"#,
        vm_name = vm_name,
        vm_dir = vm_dir,
        gpu_addr = gpu_addr,
        audio_addr = audio_addr,
        original_driver = original_driver,
        display_manager = display_manager,
        extra_pci_addrs = extra_pci_addrs_str,
        tpm_cleanup = tpm_cleanup,
        nvidia_module_load = nvidia_module_load,
    )
}

/// Result of running system setup
#[derive(Debug)]
pub enum SystemSetupResult {
    /// Setup launched in terminal window
    Launched,
    /// NixOS: Nix module written and shown in a terminal window
    LaunchedNixos { module_path: PathBuf },
    /// No terminal emulator found
    NoTerminal,
    /// Setup failed with error
    Error(String),
}

/// Run the one-time system setup for single GPU passthrough.
/// This launches an interactive terminal window with the setup script,
/// allowing the user to see output and provide input (e.g., for mkinitcpio).
///
/// On NixOS the imperative flow (writing `/etc/modprobe.d`, regenerating an
/// initramfs) is wrong: `/etc` is generated from the system configuration and
/// undeclared files are invisible to `nixos-rebuild`. There we instead write a
/// ready-to-import Nix module to the user's config dir and open a terminal
/// that shows it with rebuild instructions — no root, no `/etc` writes.
pub fn run_system_setup(gpu_driver: &str) -> SystemSetupResult {
    let (script_content, needs_root, module_path) = if is_nixos() {
        let module = generate_nixos_vfio_module(gpu_driver, host_iommu_kernel_params());
        let module_path = match nixos_vfio_module_path() {
            Some(p) => p,
            None => {
                return SystemSetupResult::Error(
                    "Could not determine the user config directory".to_string(),
                )
            }
        };
        if let Some(parent) = module_path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                return SystemSetupResult::Error(format!(
                    "Failed to create {}: {e}",
                    parent.display()
                ));
            }
        }
        if let Err(e) = fs::write(&module_path, &module) {
            return SystemSetupResult::Error(format!(
                "Failed to write {}: {e}",
                module_path.display()
            ));
        }
        (
            generate_nixos_setup_script(&module_path, &module),
            false,
            Some(module_path),
        )
    } else {
        (generate_interactive_setup_script(gpu_driver), true, None)
    };

    // Write the script where only this user can touch it. It is about to be
    // run with sudo, so a fixed name in world-writable /tmp would let another
    // local user swap it while the password prompt is up.
    let script_path = match crate::fs::write_private_file("vfio-setup.sh", &script_content, 0o700) {
        Ok(path) => path,
        Err(e) => {
            return SystemSetupResult::Error(format!("Failed to write setup script: {}", e));
        }
    };
    let Some(script_path) = script_path.to_str() else {
        return SystemSetupResult::Error("Setup script path is not valid UTF-8".to_string());
    };

    if spawn_script_in_terminal(script_path, needs_root) {
        match module_path {
            Some(path) => SystemSetupResult::LaunchedNixos { module_path: path },
            None => SystemSetupResult::Launched,
        }
    } else {
        SystemSetupResult::NoTerminal
    }
}

/// Open `script_path` in the first available terminal emulator, optionally
/// under `sudo`. Returns `false` if no terminal could be launched.
fn spawn_script_in_terminal(script_path: &str, with_sudo: bool) -> bool {
    use std::process::Command;

    // (terminal, args before the command)
    let terminals: &[(&str, &[&str])] = &[
        ("alacritty", &["-e"]),
        ("kitty", &[]),
        ("ghostty", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("xfce4-terminal", &["-x"]),
        ("xterm", &["-e"]),
    ];

    for (term, prefix) in terminals {
        if !Command::new("which")
            .arg(term)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            continue;
        }
        let mut args: Vec<&str> = prefix.to_vec();
        if with_sudo {
            args.push("sudo");
        }
        args.push(script_path);
        if Command::new(term).args(&args).spawn().is_ok() {
            return true;
        }
    }
    false
}

/// True on NixOS, where `/etc` is generated from the system configuration.
pub fn is_nixos() -> bool {
    Path::new("/etc/NIXOS").exists()
}

/// Where the generated NixOS VFIO module is written.
pub fn nixos_vfio_module_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("vm-curator").join("single-gpu-vfio.nix"))
}

/// IOMMU kernel parameters for the host CPU, from `/proc/cpuinfo` content.
///
/// `iommu=pt` (passthrough mode) keeps host-owned devices off the IOMMU page
/// tables. AMD enables its IOMMU by default, so `amd_iommu=on` is a harmless
/// explicit; Intel requires `intel_iommu=on`.
fn iommu_kernel_params(cpuinfo: &str) -> &'static [&'static str] {
    if cpuinfo.contains("GenuineIntel") {
        &["intel_iommu=on", "iommu=pt"]
    } else if cpuinfo.contains("AuthenticAMD") {
        &["amd_iommu=on", "iommu=pt"]
    } else {
        &["iommu=pt"]
    }
}

fn host_iommu_kernel_params() -> &'static [&'static str] {
    let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    iommu_kernel_params(&cpuinfo)
}

/// Generate a NixOS module declaring the single-GPU VFIO host configuration.
///
/// This is the declarative equivalent of what [`generate_interactive_setup_script`]
/// writes imperatively to `/etc/modules-load.d` and `/etc/modprobe.d`. The
/// module is self-contained and meant to be copied into the user's
/// configuration repository (a flake cannot import paths outside its tree).
pub fn generate_nixos_vfio_module(gpu_driver: &str, iommu_params: &[&str]) -> String {
    let params = iommu_params
        .iter()
        .map(|p| format!("\"{p}\""))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"# Single GPU passthrough host configuration — generated by vm-curator
#
# Copy this file into your NixOS configuration repository and add it to
# `imports` (a flake cannot import paths outside its own tree), then:
#
#   sudo nixos-rebuild switch && sudo reboot
#
# NixOS regenerates the initrd itself; no mkinitcpio/dracut step is needed.
{{ ... }}:
{{
  # IOMMU for device isolation; passthrough mode keeps host DMA off the IOMMU.
  boot.kernelParams = [ {params} ];

  # VFIO modules available at boot. The single-GPU start script unbinds the
  # GPU from `{gpu_driver}` and binds it to vfio-pci at runtime.
  boot.kernelModules = [ "vfio" "vfio_iommu_type1" "vfio_pci" ];

  boot.extraModprobeConfig = ''
    # Load VFIO before the GPU driver
    softdep {gpu_driver} pre: vfio-pci
    # disable_idle_d3: keep vfio-pci from idling passed-through devices into
    # D3cold. Modern AMD boot GPUs can get stuck there ("vfio: Unable to power
    # on device, stuck in D3"), needing a host reboot (issue #60).
    options vfio_pci disable_vga=1 disable_idle_d3=1
  '';
}}
"#
    )
}

/// Marker comments written by the FHS setup script; used to recognise the
/// files it leaves behind when it was run on NixOS before the NixOS path
/// existed, so the NixOS script can offer to remove exactly those files.
const FHS_MODULES_LOAD_MARKER: &str = "# VFIO modules for GPU passthrough";
const FHS_MODPROBE_MARKER: &str = "# Load VFIO before GPU driver";

/// NixOS variant of the interactive setup: runs unprivileged, touches nothing
/// under `/etc`, shows the generated module and the rebuild steps, and offers
/// to clean up stray files from an earlier FHS-style run.
fn generate_nixos_setup_script(module_path: &Path, module: &str) -> String {
    let module_path = module_path.display();
    format!(
        r#"#!/usr/bin/env bash
# Single GPU Passthrough System Setup (NixOS)
# Generated by vm-curator
#
# NixOS generates /etc from configuration.nix, so this script does NOT write
# to /etc/modprobe.d or /etc/modules-load.d and does not regenerate an
# initramfs. It shows the Nix module vm-curator generated for your system.

echo "================================================"
echo "  Single GPU Passthrough System Setup (NixOS)"
echo "================================================"
echo ""
echo "vm-curator wrote a NixOS module to:"
echo ""
echo "    {module_path}"
echo ""
echo "------------------------------------------------"
cat << 'NIXEOF'
{module}NIXEOF
echo "------------------------------------------------"
echo ""
echo "To apply it:"
echo "  1. Copy the file into your NixOS configuration repository, e.g."
echo "       cp {module_path} /etc/nixos/single-gpu-vfio.nix"
echo "     (or into your flake's modules directory)"
echo "  2. Add it to 'imports' in your configuration."
echo "  3. sudo nixos-rebuild switch"
echo "  4. Reboot."
echo ""

# Earlier vm-curator versions ran the FHS setup on NixOS and left undeclared
# files behind. They are honoured at boot but invisible to nixos-rebuild.
stray=()
for f in /etc/modules-load.d/vfio.conf /etc/modprobe.d/vfio.conf; do
    if [[ -f "$f" && ! -L "$f" ]] && grep -q -e '{modules_marker}' -e '{modprobe_marker}' "$f"; then
        stray+=("$f")
    fi
done
if (( ${{#stray[@]}} > 0 )); then
    echo "Found undeclared files from an earlier vm-curator setup run:"
    for f in "${{stray[@]}}"; do echo "    $f"; done
    echo "The Nix module above replaces them."
    read -r -p "Remove them now with sudo? [y/N] " answer
    if [[ "$answer" =~ ^[Yy]$ ]]; then
        sudo rm -f "${{stray[@]}}" && echo "Removed."
    else
        echo "Left in place."
    fi
    echo ""
fi

echo "After the rebuild and reboot, to use single GPU passthrough:"
echo "  1. Press Ctrl+Alt+F3 to switch to TTY3"
echo "  2. Log in with your username"
echo "  3. Run: sudo ./single-gpu-start.sh (in your VM directory)"
echo ""
echo "Press Enter to close this window..."
read -r
"#,
        modules_marker = FHS_MODULES_LOAD_MARKER,
        modprobe_marker = FHS_MODPROBE_MARKER,
    )
}

/// Generate an interactive setup script that shows progress and waits for user
fn generate_interactive_setup_script(gpu_driver: &str) -> String {
    let softdep_line = format!("softdep {} pre: vfio-pci", gpu_driver);

    format!(
        r#"#!/usr/bin/env bash
# Single GPU Passthrough System Setup
# Generated by vm-curator
#
# This script configures your system for single GPU passthrough.

set -e

echo "========================================"
echo "  Single GPU Passthrough System Setup"
echo "========================================"
echo ""
echo "This will:"
echo "  1. Create /etc/modules-load.d/vfio.conf"
echo "  2. Create /etc/modprobe.d/vfio.conf"
echo "  3. Regenerate initramfs (if applicable)"
echo ""
echo "Press Enter to continue or Ctrl+C to cancel..."
read

echo ""
echo "[1/3] Creating VFIO modules configuration..."

cat > /etc/modules-load.d/vfio.conf << 'EOF'
# VFIO modules for GPU passthrough
vfio
vfio_iommu_type1
vfio_pci
EOF

echo "  Created /etc/modules-load.d/vfio.conf"

echo ""
echo "[2/3] Creating modprobe configuration..."

cat > /etc/modprobe.d/vfio.conf << 'EOF'
# Load VFIO before GPU driver
{softdep_line}
# disable_idle_d3: keep vfio-pci from idling passed-through devices into
# D3cold. Modern AMD boot GPUs can get stuck there ("vfio: Unable to power
# on device, stuck in D3"), needing a host reboot (issue #60).
options vfio_pci disable_vga=1 disable_idle_d3=1
EOF

echo "  Created /etc/modprobe.d/vfio.conf"

echo ""
echo "[3/3] Updating boot configuration..."
echo ""

# Detect bootloader and initramfs tool
INITRAMFS_UPDATED=false

if command -v mkinitcpio &>/dev/null; then
    echo "Detected mkinitcpio - regenerating initramfs..."
    echo ""
    mkinitcpio -P
    INITRAMFS_UPDATED=true
elif command -v booster &>/dev/null; then
    echo "Detected booster - regenerating initramfs..."
    echo ""
    booster build --force
    INITRAMFS_UPDATED=true
elif command -v update-initramfs &>/dev/null; then
    echo "Detected update-initramfs - regenerating initramfs..."
    echo ""
    update-initramfs -u -k all
    INITRAMFS_UPDATED=true
elif command -v dracut &>/dev/null; then
    echo "Detected dracut - regenerating initramfs..."
    echo ""
    dracut -f --regenerate-all
    INITRAMFS_UPDATED=true
fi

# Check for Limine bootloader
if [[ -f /boot/limine.cfg ]] || [[ -f /boot/limine/limine.cfg ]] || [[ -f /boot/EFI/BOOT/limine.cfg ]]; then
    echo ""
    echo "Detected Limine bootloader."
    if [[ "$INITRAMFS_UPDATED" == "true" ]]; then
        echo "Initramfs has been updated. Limine should pick up changes on reboot."
    else
        echo ""
        echo "If you use an initramfs with Limine, please regenerate it manually."
        echo "If you boot without an initramfs, the module configs will be loaded"
        echo "by systemd-modules-load.service after boot."
    fi
fi

# Check for systemd-boot
if [[ -d /boot/loader ]] || bootctl is-installed &>/dev/null 2>&1; then
    if [[ "$INITRAMFS_UPDATED" == "false" ]]; then
        echo ""
        echo "Detected systemd-boot. Please ensure your initramfs is regenerated"
        echo "if you use one, or the modules will load via systemd-modules-load."
    fi
fi

if [[ "$INITRAMFS_UPDATED" == "false" ]]; then
    echo ""
    echo "No standard initramfs tool detected."
    echo "The VFIO modules will be loaded by systemd-modules-load.service on boot."
    echo "This should work for most setups, but if you use a custom initramfs,"
    echo "please regenerate it manually to include the VFIO modules."
fi

echo ""
echo "========================================"
echo "  Setup Complete!"
echo "========================================"
echo ""
echo "You must REBOOT your system for changes to take effect."
echo ""
echo "After reboot, to use single GPU passthrough:"
echo "  1. Press Ctrl+Alt+F3 to switch to TTY3"
echo "  2. Log in with your username"
echo "  3. Run: sudo ./single-gpu-start.sh (in your VM directory)"
echo ""
echo "Press Enter to close this window..."
read
"#,
        softdep_line = softdep_line,
    )
}

/// Extract and modify QEMU command from the VM's launch script for GPU passthrough
fn extract_qemu_command_for_passthrough(
    vm: &DiscoveredVm,
    config: &SingleGpuConfig,
    components: &LaunchScriptComponents,
    usb_passthrough_args: &str,
    pci_passthrough_args: &[String],
) -> Result<String> {
    let launch_script = fs::read_to_string(&vm.launch_script)
        .with_context(|| format!("Failed to read launch script: {:?}", vm.launch_script))?;

    // Find the QEMU command in the script
    let mut qemu_lines = Vec::new();
    let mut in_qemu_command = false;
    let mut found_qemu = false;

    for line in launch_script.lines() {
        let trimmed = line.trim();

        // Check if this is the start of a QEMU command
        if !in_qemu_command {
            // Skip 'exec' prefix - we don't want exec because it prevents cleanup trap
            if (trimmed.starts_with("qemu-system-")
                || trimmed.starts_with("\"$QEMU\"")
                || trimmed.starts_with("$QEMU "))
                && !trimmed.starts_with('#')
            {
                in_qemu_command = true;
                found_qemu = true;
            } else if trimmed.starts_with("exec qemu-system-") && !trimmed.starts_with('#') {
                // Remove 'exec' prefix
                in_qemu_command = true;
                found_qemu = true;
                let without_exec = trimmed.strip_prefix("exec ").unwrap_or(trimmed);
                qemu_lines.push(without_exec.to_string());
                if !trimmed.ends_with('\\') {
                    break;
                }
                continue;
            }
        }

        if in_qemu_command {
            qemu_lines.push(line.to_string());

            // Check if this is the last line of the command
            if !trimmed.ends_with('\\') {
                break;
            }
        }
    }

    if !found_qemu {
        // Fallback: generate a basic QEMU command
        return Ok(generate_basic_qemu_command(
            vm,
            config,
            components,
            usb_passthrough_args,
            pci_passthrough_args,
        ));
    }

    // Build the modified QEMU command
    let mut qemu_cmd = qemu_lines.join("\n");

    // Replace any hardcoded -name with $VM_NAME variable (for cleanup to work correctly)
    qemu_cmd = RE_NAME
        .replace_all(&qemu_cmd, r#"-name "$VM_NAME""#)
        .to_string();

    // Remove existing -display if present (we'll use the GPU's display)
    qemu_cmd = RE_DISPLAY.replace_all(&qemu_cmd, "").to_string();

    // Remove existing -vga if present
    qemu_cmd = RE_VGA.replace_all(&qemu_cmd, "").to_string();

    // Remove emulated graphics devices (virtio-vga-gl, qxl, etc.) — the physical
    // passed-through GPU handles the display, and QEMU aborts if such a device is
    // present alongside -display none/-vga none (#58).
    qemu_cmd = RE_GRAPHICS_DEVICE.replace_all(&qemu_cmd, "").to_string();

    // Remove existing audio devices (no user session available for audio)
    qemu_cmd = RE_AUDIODEV.replace_all(&qemu_cmd, "").to_string();
    qemu_cmd = RE_SOUNDHW.replace_all(&qemu_cmd, "").to_string();

    // Remove CD-ROM/ISO arguments - single-GPU passthrough is for running installed VMs,
    // not installation. Use standard launch.sh for installation.
    qemu_cmd = RE_CDROM.replace_all(&qemu_cmd, "").to_string();
    qemu_cmd = RE_DRIVE_CDROM.replace_all(&qemu_cmd, "").to_string();
    qemu_cmd = RE_DRIVE_ISO.replace_all(&qemu_cmd, "").to_string();

    // Clean up empty continuation lines
    while RE_EMPTY_CONT.is_match(&qemu_cmd) {
        qemu_cmd = RE_EMPTY_CONT.replace_all(&qemu_cmd, "\\\n").to_string();
    }

    // Build passthrough arguments
    let mut passthrough_args = Vec::new();

    // GPU passthrough (no x-vga=on - incompatible with modern NVIDIA GPUs)
    passthrough_args.push(gpu_passthrough_device(config));

    // Audio passthrough (if present)
    if let Some(ref audio) = config.audio {
        passthrough_args.push(format!("-device vfio-pci,host={}", audio.address));
    }

    // Display settings - none (output goes to physical GPU)
    passthrough_args.push("-display none".to_string());
    passthrough_args.push("-vga none".to_string());

    // Add virtio-rng for entropy
    passthrough_args.push("-device virtio-rng-pci".to_string());

    // USB passthrough (from launch.sh config)
    if !usb_passthrough_args.is_empty() {
        passthrough_args.push(usb_passthrough_args.to_string());
    }

    // PCI passthrough (from launch.sh config - network cards, USB controllers, etc.)
    for pci_arg in pci_passthrough_args {
        passthrough_args.push(pci_arg.clone());
    }

    // Hide the hypervisor from the guest if configured (#71): NVIDIA drivers
    // historically refused to run in a VM without this, and modern AMD (RDNA3/4)
    // Windows drivers black-screen or Code 43 without it too.
    let hide_kvm_cpu_flags = if config.hide_kvm {
        Some(format!("-cpu {}", HIDE_KVM_CPU_FLAGS))
    } else {
        None
    };

    // Add passthrough args to the QEMU command
    let passthrough_str = passthrough_args.join(" \\\n    ");
    qemu_cmd = append_passthrough_args(&qemu_cmd, &passthrough_str);

    // Replace -cpu host with hypervisor-hiding flags if needed
    if let Some(flags) = hide_kvm_cpu_flags {
        if RE_CPU_HOST.is_match(&qemu_cmd) {
            qemu_cmd = RE_CPU_HOST.replace(&qemu_cmd, flags.as_str()).to_string();
        }
    }

    // Add kernel_irqchip=on to machine options if not present
    if !qemu_cmd.contains("kernel_irqchip") {
        if let Some(caps) = RE_MACHINE.captures(&qemu_cmd) {
            let machine_opts = caps.get(1).unwrap().as_str();
            if !machine_opts.contains("kernel_irqchip") {
                let new_opts = format!("{},kernel_irqchip=on", machine_opts);
                qemu_cmd = RE_MACHINE
                    .replace(&qemu_cmd, format!("-machine {}", new_opts).as_str())
                    .to_string();
            }
        }
    }

    // Fix boot order if it's set to 'd' (CD-ROM first) - use 'c' (disk first) for normal boot
    qemu_cmd = RE_BOOT_D.replace(&qemu_cmd, "-boot order=c").to_string();

    Ok(qemu_cmd)
}

/// Append passthrough arguments to the end of an extracted QEMU command.
///
/// We must NOT split at the last backslash and discard the remainder: the final
/// argument's value may live on its own continuation line (e.g. `-qmp \`
/// followed by `unix:$VM_DIR/qemu.sock,...`). Dropping that line leaves a
/// dangling flag with no value, so QEMU treats the next token as the value and
/// aborts — `-qmp -device: '-device' is not a valid char driver` (issue #48).
///
/// Instead, strip any single trailing continuation backslash left over from
/// earlier argument removals (display/vga/audio), then append the new args.
fn append_passthrough_args(qemu_cmd: &str, passthrough_str: &str) -> String {
    let tail = qemu_cmd.trim_end();
    let tail = tail.strip_suffix('\\').unwrap_or(tail).trim_end();
    format!("{} \\\n    {}", tail, passthrough_str)
}

/// Generate a basic QEMU command when the launch script can't be parsed
fn generate_basic_qemu_command(
    vm: &DiscoveredVm,
    config: &SingleGpuConfig,
    components: &LaunchScriptComponents,
    usb_passthrough_args: &str,
    pci_passthrough_args: &[String],
) -> String {
    let qemu_emulator = vm.config.emulator.command();
    let memory = vm.config.memory_mb;
    let cpu_cores = vm.config.cpu_cores;

    // Hide the hypervisor from the guest if configured (#71)
    let cpu_flags = if config.hide_kvm {
        HIDE_KVM_CPU_FLAGS
    } else {
        "host"
    };

    let mut cmd = format!(
        r#"{} \
    -name "$VM_NAME" \
    -machine q35,accel=kvm,kernel_irqchip=on \
    -cpu {} \
    -m {} \
    -smp {} \
    -enable-kvm"#,
        qemu_emulator, cpu_flags, memory, cpu_cores
    );

    // Add SMBIOS options if present (for Windows to avoid corporate machine detection)
    if components.smbios_opts.is_some() {
        cmd.push_str(
            r#" \
    "${SMBIOS_OPTS[@]}""#,
        );
    }

    // Add UEFI if present. Derive the pflash format from the firmware file
    // extension so qcow2 OVMF images (e.g. Fedora's 4M firmware) work; the CODE
    // and VARS files always share a format because they come from one pair.
    if components.has_uefi {
        let ovmf_format = match components.ovmf_code.as_deref() {
            Some(path) if path.ends_with(".qcow2") => "qcow2",
            _ => "raw",
        };
        cmd.push_str(&format!(
            r#" \
    -drive if=pflash,format={fmt},readonly=on,file="$OVMF_CODE" \
    -drive if=pflash,format={fmt},file="$OVMF_VARS""#,
            fmt = ovmf_format
        ));
    }

    // Add TPM if present
    if components.has_tpm {
        cmd.push_str(
            r#" \
    -chardev socket,id=chrtpm,path="$TPM_DIR/swtpm-sock" \
    -tpmdev emulator,id=tpm0,chardev=chrtpm \
    -device tpm-tis,tpmdev=tpm0"#,
        );
    }

    // Add disk
    if let Some(disk) = vm.config.primary_disk() {
        let format_str = match &disk.format {
            crate::vm::qemu_config::DiskFormat::Qcow2 => "qcow2",
            crate::vm::qemu_config::DiskFormat::Raw => "raw",
            crate::vm::qemu_config::DiskFormat::Vmdk => "vmdk",
            crate::vm::qemu_config::DiskFormat::Vdi => "vdi",
            crate::vm::qemu_config::DiskFormat::Other(s) => s.as_str(),
        };
        cmd.push_str(&format!(
            r#" \
    -drive file="$DISK",format={},if=virtio"#,
            format_str
        ));
    }

    // Add GPU passthrough (no x-vga=on - incompatible with modern NVIDIA GPUs)
    cmd.push_str(&format!(
        r#" \
    {}"#,
        gpu_passthrough_device(config)
    ));

    // Add audio (if present)
    if let Some(ref audio) = config.audio {
        cmd.push_str(&format!(
            r#" \
    -device vfio-pci,host={}"#,
            audio.address
        ));
    }

    // Display settings - none (output goes to physical GPU)
    cmd.push_str(
        r#" \
    -display none \
    -vga none"#,
    );

    // Add virtio-rng for entropy
    cmd.push_str(
        r#" \
    -device virtio-rng-pci"#,
    );

    // Add USB passthrough
    if !usb_passthrough_args.is_empty() {
        cmd.push_str(&format!(
            r#" \
    {}"#,
            usb_passthrough_args
        ));
    } else {
        // Placeholder for USB - user needs to configure
        cmd.push_str(
            r#" \
    # USB passthrough - configure via USB Passthrough in VM Management
    -usb"#,
        );
    }

    // Add PCI passthrough (network cards, USB controllers, etc.)
    for pci_arg in pci_passthrough_args {
        cmd.push_str(&format!(
            r#" \
    {}"#,
            pci_arg
        ));
    }

    // Add shared folders.
    if let Some(shared_ref) = shared_folders_args_ref(components) {
        cmd.push_str(&format!(
            r#" \
    {}"#,
            shared_ref
        ));
    }

    // Boot from disk
    cmd.push_str(
        r#" \
    -boot order=c"#,
    );

    cmd
}

/// Delete single GPU scripts for a VM
pub fn delete_scripts(vm_path: &Path) -> Result<()> {
    let scripts = ["single-gpu-start.sh", "single-gpu-restore.sh"];

    for script in scripts {
        let path = vm_path.join(script);
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("Failed to delete script: {:?}", path))?;
        }
    }

    Ok(())
}

/// Regenerate single-GPU scripts if they exist
/// Returns Ok(true) if scripts were regenerated, Ok(false) if no scripts exist
pub fn regenerate_if_exists(vm: &DiscoveredVm, config: &SingleGpuConfig) -> Result<bool> {
    use crate::hardware::scripts_exist;

    if !scripts_exist(&vm.path) {
        return Ok(false);
    }

    // Scripts exist, regenerate them
    generate_single_gpu_scripts(vm, config)?;
    Ok(true)
}

/// Regenerate single-GPU scripts using saved config from file
/// This is used when the app doesn't have single_gpu_config in memory (e.g., after restart)
/// Returns Ok(true) if scripts were regenerated, Ok(false) if no scripts or config exist
pub fn regenerate_from_saved_config(vm: &DiscoveredVm) -> Result<bool> {
    use crate::hardware::{load_config, scripts_exist};

    if !scripts_exist(&vm.path) {
        return Ok(false);
    }

    // Try to load saved config
    let config =
        load_config(&vm.path).ok_or_else(|| anyhow::anyhow!("No saved single-GPU config found"))?;

    // Regenerate scripts
    generate_single_gpu_scripts(vm, &config)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression test for issue #48: when the extracted QEMU command ends with
    /// a flag whose value is on its own continuation line (the QMP socket, which
    /// `create.rs` appends last as two separate `\`-joined arguments), the
    /// passthrough args must be appended *after* the value, not in place of it.
    #[test]
    fn append_keeps_qmp_value_intact() {
        let qemu_cmd = "qemu-system-x86_64 \\\n        -m 2048 \\\n        -qmp \\\n        unix:$VM_DIR/qemu.sock,server=on,wait=off";
        let result = append_passthrough_args(
            qemu_cmd,
            "-device vfio-pci,host=01:00.0,multifunction=on \\\n    -display none",
        );

        // The QMP value must survive...
        assert!(
            result.contains("-qmp \\\n        unix:$VM_DIR/qemu.sock,server=on,wait=off"),
            "QMP socket value was dropped:\n{result}"
        );
        // ...and -qmp must never be immediately followed by -device (the crash).
        assert!(
            !result.contains("-qmp \\\n    -device"),
            "-qmp left dangling before -device:\n{result}"
        );
        // Passthrough args are present.
        assert!(result.contains("-device vfio-pci,host=01:00.0,multifunction=on"));
    }

    /// A trailing continuation backslash (left when the final arg, e.g. -display,
    /// was stripped) should be collapsed rather than producing a dangling `\`.
    #[test]
    fn append_strips_trailing_backslash() {
        let qemu_cmd = "qemu-system-x86_64 \\\n        -m 2048 \\";
        let result = append_passthrough_args(qemu_cmd, "-display none");
        assert_eq!(
            result,
            "qemu-system-x86_64 \\\n        -m 2048 \\\n    -display none"
        );
        // No double backslash / empty continuation line.
        assert!(!result.contains("\\\n\\"));
    }

    /// A command ending in a normal argument (no trailing backslash) keeps that
    /// argument and gets the new args appended.
    #[test]
    fn append_preserves_final_argument() {
        let qemu_cmd = "qemu-system-x86_64 \\\n        -device virtio-net-pci,netdev=net0";
        let result = append_passthrough_args(qemu_cmd, "-display none");
        assert!(result.contains("-device virtio-net-pci,netdev=net0 \\\n    -display none"));
    }

    #[test]
    fn graphics_device_regex_removes_emulated_gpus() {
        // Bare and option-suffixed emulated graphics devices are stripped (#58).
        for arg in [
            "-device virtio-vga-gl",
            "-device virtio-vga-gl,id=gpu0",
            "-device virtio-vga",
            "-device qxl-vga",
            "-device qxl",
            "-device VGA",
            "-device bochs-display",
        ] {
            assert_eq!(
                RE_GRAPHICS_DEVICE.replace_all(arg, "").trim(),
                "",
                "expected {arg:?} to be fully removed"
            );
        }
    }

    #[test]
    fn graphics_device_regex_keeps_passthrough_and_other_devices() {
        // Must not touch the passed-through GPU or unrelated devices.
        for arg in [
            "-device vfio-pci,host=0000:01:00.0,multifunction=on",
            "-device virtio-net-pci,netdev=net0",
            "-device virtio-rng-pci",
            "-device qemu-xhci,id=xhci",
        ] {
            assert_eq!(
                RE_GRAPHICS_DEVICE.replace_all(arg, ""),
                arg,
                "expected {arg:?} to be left unchanged"
            );
        }
    }

    fn amd_gpu_config(gpu_rom: Option<String>) -> SingleGpuConfig {
        use crate::hardware::{DisplayManager, GpuDriver, PciDevice};
        let gpu = PciDevice {
            address: "0000:e4:00.0".to_string(),
            vendor_id: 0x1002,
            device_id: 0x1681,
            vendor_name: "AMD/ATI".to_string(),
            device_name: "Radeon 680M".to_string(),
            class_code: 0x030000,
            driver: Some("amdgpu".to_string()),
            iommu_group: Some(10),
            is_boot_vga: true,
            subsystem_vendor_id: 0,
            subsystem_device_id: 0,
        };
        SingleGpuConfig {
            gpu,
            audio: None,
            iommu_group_devices: Vec::new(),
            original_driver: GpuDriver::Amdgpu,
            display_manager: DisplayManager::Gdm,
            gpu_rom,
            hide_kvm: true,
        }
    }

    /// The start/restore scripts run as root: hostile values from a saved
    /// config file must be refused, not written.
    #[test]
    fn root_script_inputs_are_validated() {
        use crate::hardware::{DisplayManager, GpuDriver};

        assert!(validate_single_gpu_inputs(&amd_gpu_config(None)).is_ok());
        assert!(
            validate_single_gpu_inputs(&amd_gpu_config(Some("/home/u/my vbios.rom".into())))
                .is_ok()
        );

        let mut cfg = amd_gpu_config(None);
        cfg.gpu.address = "0000:e4:00.0\"; touch /root/pwned; \"".to_string();
        assert!(validate_single_gpu_inputs(&cfg).is_err());

        let mut cfg = amd_gpu_config(None);
        cfg.original_driver = GpuDriver::Other("amdgpu; touch /root/pwned".to_string());
        assert!(validate_single_gpu_inputs(&cfg).is_err());

        let mut cfg = amd_gpu_config(None);
        cfg.display_manager = DisplayManager::Unknown("gdm $(touch /root/pwned)".to_string());
        assert!(validate_single_gpu_inputs(&cfg).is_err());

        for rom in [
            "/x.rom\"; id; \"",
            "/x$(id).rom",
            "/x`id`.rom",
            "/x.rom,x-vga=on",
            "rel.rom",
        ] {
            assert!(
                validate_single_gpu_inputs(&amd_gpu_config(Some(rom.to_string()))).is_err(),
                "{rom}"
            );
        }
    }

    #[test]
    fn gpu_device_includes_romfile_when_set() {
        let cfg = amd_gpu_config(Some("/home/u/vbios.rom".to_string()));
        assert_eq!(
            gpu_passthrough_device(&cfg),
            "-device vfio-pci,host=0000:e4:00.0,multifunction=on,romfile=\"/home/u/vbios.rom\""
        );
    }

    #[test]
    fn gpu_device_omits_romfile_when_unset_or_empty() {
        let expected = "-device vfio-pci,host=0000:e4:00.0,multifunction=on";
        assert_eq!(gpu_passthrough_device(&amd_gpu_config(None)), expected);
        assert_eq!(
            gpu_passthrough_device(&amd_gpu_config(Some(String::new()))),
            expected
        );
    }

    /// Issue #71: with hide_kvm on, `-cpu host` in the parsed launch.sh must be
    /// replaced with the hypervisor-hiding flags — for AMD GPUs too, not just
    /// NVIDIA (modern AMD Windows drivers also refuse to run in a visible VM).
    #[test]
    fn hide_kvm_replaces_cpu_host_for_amd_gpu() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm_with_cpu_host(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        assert!(script.contains("kvm=off"), "kvm=off missing:\n{script}");
        assert!(script.contains("hv_vendor_id="), "hv_vendor_id missing");
        assert!(
            !script.contains("-cpu host \\"),
            "-cpu host left unreplaced"
        );
    }

    /// With hide_kvm off, the guest CPU config must be left untouched.
    #[test]
    fn generated_scripts_use_env_bash_shebang() {
        // These scripts are executed directly (`sudo <script>`), so a hard-coded
        // /bin/bash breaks them on NixOS, which only provides /bin/sh.
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm_with_cpu_host(tmp.path());
        let config = amd_gpu_config(None);

        let start = generate_start_script(&vm, &config).unwrap();
        assert!(start.starts_with("#!/usr/bin/env bash\n"), "{start:.40}");
        let restore = generate_restore_script(&vm, &config);
        assert!(
            restore.starts_with("#!/usr/bin/env bash\n"),
            "{restore:.40}"
        );
        let setup = generate_interactive_setup_script("nvidia");
        assert!(setup.starts_with("#!/usr/bin/env bash\n"), "{setup:.40}");
    }

    #[test]
    fn hide_kvm_off_leaves_cpu_host_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm_with_cpu_host(tmp.path());
        let mut config = amd_gpu_config(None);
        config.hide_kvm = false;
        let script = generate_start_script(&vm, &config).unwrap();

        assert!(!script.contains("kvm=off"));
        assert!(!script.contains("hv_vendor_id="));
        assert!(script.contains("-cpu host"));
    }

    /// Like test_vm, but the launch.sh sets `-cpu host` so the hide-KVM
    /// replacement path is exercised.
    fn test_vm_with_cpu_host(dir: &Path) -> DiscoveredVm {
        let launch = dir.join("launch.sh");
        fs::write(
            &launch,
            "#!/bin/bash\nqemu-system-x86_64 \\\n    -machine q35,accel=kvm \\\n    -cpu host \\\n    -m 4096 \\\n    -display sdl,gl=on \\\n    -device virtio-net-pci,netdev=net0\n",
        )
        .unwrap();
        DiscoveredVm {
            id: "test-vm".to_string(),
            path: dir.to_path_buf(),
            launch_script: launch,
            config: Default::default(),
            custom_name: None,
            os_profile: None,
            notes: None,
        }
    }

    /// Build a minimal VM directory with a parseable launch.sh
    fn test_vm(dir: &Path) -> DiscoveredVm {
        let launch = dir.join("launch.sh");
        fs::write(
            &launch,
            "#!/bin/bash\nqemu-system-x86_64 \\\n    -machine q35,accel=kvm \\\n    -m 4096 \\\n    -display sdl,gl=on \\\n    -device virtio-net-pci,netdev=net0\n",
        )
        .unwrap();
        DiscoveredVm {
            id: "test-vm".to_string(),
            path: dir.to_path_buf(),
            launch_script: launch,
            config: Default::default(),
            custom_name: None,
            os_profile: None,
            notes: None,
        }
    }

    /// Regression test for issue #61: the start script must detach fbcon and the
    /// generic framebuffers before unloading the GPU driver — unloading while
    /// fbcon still renders the active TTY through the GPU can hard-hang or power
    /// off the host, especially on AMD APUs.
    #[test]
    fn start_script_detaches_consoles_before_driver_unload() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        let detach = script
            .find("echo 0 > \"$vtcon/bind\"")
            .expect("vtcon detach missing");
        let efifb = script
            .find("efi-framebuffer/unbind 2>")
            .expect("efifb unbind missing");
        let unload = script
            .find("modprobe -r amdgpu")
            .expect("driver unload missing");
        assert!(detach < unload, "consoles must detach before driver unload");
        assert!(efifb < unload, "efifb must unbind before driver unload");
    }

    /// Issue #61: a GPU driver that refuses to unload must abort the script
    /// (letting the cleanup trap restore the display), never be force-unbound.
    #[test]
    fn start_script_aborts_instead_of_force_unbinding_gpu() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        assert!(script.contains("driver did not unload"));
        assert!(
            !script.contains("echo \"$GPU_ADDR\" > /sys/bus/pci/drivers/$current_driver/unbind")
        );
        // The abort path must also skip the PCI remove/rescan teardown in cleanup.
        assert!(script.contains("skipping PCI rebind"));
    }

    /// Issue #61: cleanup and the emergency restore script must reattach the
    /// EFI framebuffer and virtual consoles so the TTY comes back.
    #[test]
    fn scripts_reattach_consoles_on_restore() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let cfg = amd_gpu_config(None);

        let start = generate_start_script(&vm, &cfg).unwrap();
        assert!(start.contains("echo 1 > \"$vtcon/bind\""));
        assert!(start.contains("efi-framebuffer/bind 2>"));

        let restore = generate_restore_script(&vm, &cfg);
        assert!(restore.contains("echo 1 > \"$vtcon/bind\""));
        assert!(restore.contains("efi-framebuffer/bind 2>"));
    }

    /// Integrated GPUs (the amd_gpu_config fixture is a Rembrandt 680M APU)
    /// get an extra header warning in the generated start script.
    #[test]
    fn start_script_warns_for_integrated_gpu() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();
        assert!(script.contains("integrated GPU (APU)"));
    }

    /// Issue #64: amdgpu only unloads once every DRM fd holder is gone. Before
    /// attempting the module unload the script must wait for the display
    /// manager to actually stop, sweep processes holding /dev/dri nodes, and
    /// release the GPU's sibling PCI functions (e.g. HDMI audio).
    #[test]
    fn start_script_releases_drm_holders_before_unload() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        let unload = script
            .find("modprobe -r amdgpu")
            .expect("driver unload missing");
        let dm_wait = script
            .find("systemctl is-active --quiet \"$DISPLAY_MANAGER\"")
            .expect("display-manager stop polling missing");
        let drm_sweep = script
            .find("fuser -k -TERM \"${gpu_nodes[@]}\"")
            .expect("DRM fd holder sweep missing");
        let sibling = script
            .find("Releasing GPU audio function")
            .expect("audio sibling release missing");

        assert!(dm_wait < unload, "DM stop poll must precede driver unload");
        assert!(drm_sweep < unload, "DRM sweep must precede driver unload");
        assert!(
            sibling < unload,
            "sibling function release must precede driver unload"
        );
        // The sibling loop must skip the GPU function itself (force-unbinding
        // the GPU is exactly what issue #61 forbids) and must only touch
        // audio-class functions — APU slots also carry USB controllers whose
        // unbind would kill the user's TTY keyboard.
        assert!(script.contains("[[ \"$addr\" == \"$GPU_ADDR\" ]]"));
        assert!(script.contains("0x0401*|0x0403*"));
    }

    /// Issue #64: the module unload is retried (late holders need a moment to
    /// exit) instead of a single silent attempt.
    #[test]
    fn start_script_retries_module_unload() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        let retry = script
            .find("for _ in $(seq 1 5); do")
            .expect("unload retry loop missing");
        let unload = script
            .find("modprobe -r amdgpu")
            .expect("driver unload missing");
        assert!(retry < unload, "modprobe -r must run inside the retry loop");
    }

    /// The scripts are emitted from format! templates, so a stray brace or
    /// quote breaks them silently — have bash itself syntax-check the output.
    #[test]
    fn generated_scripts_are_valid_bash() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let cfg = amd_gpu_config(None);

        let start = generate_start_script(&vm, &cfg).unwrap();
        let restore = generate_restore_script(&vm, &cfg);
        for (name, content) in [("start", &start), ("restore", &restore)] {
            let path = tmp.path().join(format!("{name}.sh"));
            fs::write(&path, content).unwrap();
            let out = std::process::Command::new("bash")
                .arg("-n")
                .arg(&path)
                .output();
            let Ok(out) = out else {
                return; // bash not available in this environment — skip
            };
            assert!(
                out.status.success(),
                "{name} script has bash syntax errors:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// Issue #64: when the unload still fails, the abort message must include
    /// diagnostics (module refcounts, /dev/dri holders) so bug reports tell us
    /// what held the GPU.
    #[test]
    fn start_script_prints_unload_diagnostics_on_abort() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        assert!(script.contains("driver did not unload"));
        assert!(script.contains("Diagnostics (please include these in bug reports)"));
        assert!(script.contains("lsmod"));
        // Deep diagnostics (#75): namespace-proof /proc fd scan (fuser misses
        // flatpak/containers), plus framebuffer and vtconsole state — the
        // classic invisible refcount holders on APUs.
        assert!(script.contains("/proc/[0-9]*/fd/*"));
        assert!(script.contains("/dev/dri/*|/dev/kfd"));
        assert!(script.contains("Framebuffers:"));
        assert!(script.contains("Virtual console binds"));
    }

    /// Issue #75: /dev/kfd (amdgpu compute node) holders pin the module just
    /// like /dev/dri holders, but were invisible to the sweep and diagnostics.
    #[test]
    fn start_script_sweeps_kfd_holders() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        let kfd = script
            .find("[[ -e /dev/kfd ]] && gpu_nodes+=(/dev/kfd)")
            .expect("kfd missing from GPU node sweep");
        let unload = script
            .find("modprobe -r amdgpu")
            .expect("driver unload missing");
        assert!(kfd < unload, "kfd sweep must precede driver unload");
    }

    /// Issue #75: device unbind (as opposed to module unload) is available as
    /// a last resort, but ONLY behind an explicit env-var opt-in — on some AMD
    /// APUs it hard-hangs or powers off the machine (issue #61), so it must
    /// never run by default. The existing
    /// `start_script_aborts_instead_of_force_unbinding_gpu` test continues to
    /// guarantee there is no unconditional unbind.
    #[test]
    fn start_script_gates_device_unbind_behind_env_opt_in() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();

        let gate = script
            .find("\"${VMC_APU_FORCE_UNBIND:-0}\" == \"1\"")
            .expect("force-unbind env gate missing");
        let unbind = script
            .find("> \"/sys/bus/pci/devices/$GPU_ADDR/driver/unbind\"")
            .expect("gated device unbind missing");
        assert!(
            gate < unbind,
            "device unbind must come after the env-var gate"
        );
        // The gated block must warn about the hang/power-off risk before
        // touching sysfs, and the abort message must advertise the opt-in.
        let warning = script
            .find("can hard-hang or power off")
            .expect("force-unbind warning missing");
        assert!(warning > gate && warning < unbind);
        assert!(script.contains("sudo VMC_APU_FORCE_UNBIND=1 $0"));
    }

    #[test]
    fn filter_bindable_drops_host_bridge() {
        // The host bridge must never reach EXTRA_PCI_ADDRS regardless of host
        // enumeration; a clearly-bogus (non-infrastructure, non-enumerated)
        // address is kept (#58).
        let addrs = vec![
            "0000:00:00.0".to_string(), // host bridge -> dropped unconditionally
            "0000:ee:1f.7".to_string(), // not present on any host -> kept
        ];
        let filtered = filter_bindable_pci_addresses(addrs);
        assert!(!filtered.iter().any(|a| a == "0000:00:00.0"));
        assert!(filtered.iter().any(|a| a == "0000:ee:1f.7"));
    }

    /// Issue #60: the generated modprobe config must set disable_idle_d3=1 so
    /// vfio-pci never idles a passed-through boot GPU into D3cold — modern AMD
    /// cards get stuck there ("Unable to power on device, stuck in D3") and
    /// need a host reboot to recover.
    #[test]
    fn setup_script_disables_idle_d3() {
        let script = generate_interactive_setup_script("amdgpu");
        assert!(script.contains("options vfio_pci disable_vga=1 disable_idle_d3=1"));
    }

    #[test]
    fn fhs_setup_script_markers_match_what_it_writes() {
        // The NixOS script recognises stray files by these markers; they must
        // be exactly what the FHS script writes, or cleanup silently misses.
        let script = generate_interactive_setup_script("nvidia");
        assert!(script.contains(FHS_MODULES_LOAD_MARKER));
        assert!(script.contains(FHS_MODPROBE_MARKER));
    }

    #[test]
    fn iommu_kernel_params_follow_cpu_vendor() {
        assert_eq!(
            iommu_kernel_params("vendor_id\t: AuthenticAMD\n"),
            &["amd_iommu=on", "iommu=pt"]
        );
        assert_eq!(
            iommu_kernel_params("vendor_id\t: GenuineIntel\n"),
            &["intel_iommu=on", "iommu=pt"]
        );
        assert_eq!(iommu_kernel_params(""), &["iommu=pt"]);
    }

    #[test]
    fn nixos_vfio_module_declares_everything_the_fhs_script_writes() {
        let module = generate_nixos_vfio_module("nvidia", &["amd_iommu=on", "iommu=pt"]);
        assert!(module.contains(r#"boot.kernelParams = [ "amd_iommu=on" "iommu=pt" ];"#));
        assert!(
            module.contains(r#"boot.kernelModules = [ "vfio" "vfio_iommu_type1" "vfio_pci" ];"#)
        );
        assert!(module.contains("softdep nvidia pre: vfio-pci"));
        assert!(module.contains("options vfio_pci disable_vga=1 disable_idle_d3=1"));
        // Must be a complete, importable module.
        assert!(module.contains("{ ... }:"));
        // Users must not try to import it from outside their flake tree.
        assert!(module.contains("Copy this file into your NixOS configuration repository"));
    }

    #[test]
    fn nixos_setup_script_never_touches_etc_or_initramfs_tools() {
        let module = generate_nixos_vfio_module("amdgpu", &["amd_iommu=on", "iommu=pt"]);
        let script = generate_nixos_setup_script(
            Path::new("/home/u/.config/vm-curator/single-gpu-vfio.nix"),
            &module,
        );
        assert!(script.starts_with("#!/usr/bin/env bash\n"));
        assert!(!script.contains("cat > /etc/"));
        // The module's comment may *mention* these tools; the script must never
        // probe for or invoke them.
        for cmd in [
            "command -v",
            "mkinitcpio -P",
            "dracut -f",
            "update-initramfs -u",
            "booster build",
        ] {
            assert!(!script.contains(cmd), "{cmd} has no place on NixOS");
        }
        assert!(script.contains("/home/u/.config/vm-curator/single-gpu-vfio.nix"));
        assert!(script.contains("sudo nixos-rebuild switch"));
        // The module itself is embedded verbatim for the user to read.
        assert!(script.contains("softdep amdgpu pre: vfio-pci"));
        // Stray-file cleanup targets exactly the FHS script's files, by marker.
        assert!(script.contains("/etc/modules-load.d/vfio.conf /etc/modprobe.d/vfio.conf"));
        assert!(script.contains(FHS_MODULES_LOAD_MARKER));
        assert!(script.contains(FHS_MODPROBE_MARKER));
        // Only the optional cleanup escalates; the script itself runs unprivileged.
        assert_eq!(script.matches("sudo rm -f").count(), 1);
    }

    #[test]
    fn start_script_kills_wayland_compositors_by_exact_process_name() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm_with_cpu_host(tmp.path());
        let script = generate_start_script(&vm, &amd_gpu_config(None)).unwrap();
        let kill_line = script
            .lines()
            .find(|l| l.starts_with("for proc in "))
            .expect("compositor kill loop");
        assert!(kill_line.contains(" niri"), "{kill_line}");
        assert!(kill_line.contains(" Hyprland"), "{kill_line}");
        assert!(
            !kill_line.contains(" hyprland"),
            "lowercase never matches: {kill_line}"
        );
    }

    #[test]
    fn parse_launch_script_preserves_shared_folders_array() {
        let script = r#"#!/bin/bash
# >>> Shared Folders (managed by vm-curator) >>>
SHARED_FOLDERS_ARGS=(
    -fsdev
    'local,id=fsdev0,path=/home/user/My Documents,security_model=mapped-xattr'
    -device
    'virtio-9p-pci,fsdev=fsdev0,mount_tag=host_my_documents'
)
# <<< Shared Folders <<<
qemu-system-x86_64 "${SHARED_FOLDERS_ARGS[@]}"
"#;

        let components = parse_launch_script(script);
        let shared = components
            .shared_folders_args
            .as_deref()
            .expect("shared folder args should be extracted");
        assert!(shared.contains("SHARED_FOLDERS_ARGS=("));
        assert!(shared.contains("path=/home/user/My Documents"));

        let dir = tempfile::tempdir().unwrap();
        let vm = DiscoveredVm {
            id: "test-vm".to_string(),
            path: dir.path().to_path_buf(),
            launch_script: dir.path().join("launch.sh"),
            config: crate::vm::QemuConfig::default(),
            custom_name: None,
            os_profile: None,
            notes: None,
        };

        let vars = generate_variable_definitions(&vm, &components);
        assert!(vars.contains("SHARED_FOLDERS_ARGS=("));
        assert!(vars.contains("path=/home/user/My Documents"));
    }

    #[test]
    fn parse_launch_script_stops_shared_folders_array_on_final_arg_line_close() {
        let script = r#"#!/bin/bash
# >>> Shared Folders (managed by vm-curator) >>>
SHARED_FOLDERS_ARGS=(
    -fsdev
    'local,id=fsdev0,path=/home/user/My Documents,security_model=mapped-xattr'
    -device
    'virtio-9p-pci,fsdev=fsdev0,mount_tag=host_my_documents' )
# <<< Shared Folders <<<
qemu-system-x86_64 "${SHARED_FOLDERS_ARGS[@]}"
echo after
"#;

        let components = parse_launch_script(script);
        let shared = components
            .shared_folders_args
            .as_deref()
            .expect("shared folder args should be extracted");
        assert!(shared.contains("SHARED_FOLDERS_ARGS=("));
        assert!(shared.contains("mount_tag=host_my_documents"));
        assert!(!shared.contains("# <<< Shared Folders <<<"));
        assert!(!shared.contains("qemu-system-x86_64"));
        assert!(!shared.contains("echo after"));

        let dir = tempfile::tempdir().unwrap();
        let vm = DiscoveredVm {
            id: "test-vm".to_string(),
            path: dir.path().to_path_buf(),
            launch_script: dir.path().join("launch.sh"),
            config: crate::vm::QemuConfig::default(),
            custom_name: None,
            os_profile: None,
            notes: None,
        };

        let vars = generate_variable_definitions(&vm, &components);
        assert!(!vars.contains("qemu-system-x86_64"));
        assert!(!vars.contains("echo after"));
    }

    fn nvidia_sddm_config() -> SingleGpuConfig {
        use crate::hardware::{DisplayManager, GpuDriver, PciDevice};
        let gpu = PciDevice {
            address: "0000:01:00.0".to_string(),
            vendor_id: 0x10de,
            device_id: 0x2504,
            vendor_name: "NVIDIA".to_string(),
            device_name: "GeForce RTX 3060".to_string(),
            class_code: 0x030000,
            driver: Some("nvidia".to_string()),
            iommu_group: Some(12),
            is_boot_vga: true,
            subsystem_vendor_id: 0,
            subsystem_device_id: 0,
        };
        SingleGpuConfig {
            gpu,
            audio: None,
            iommu_group_devices: Vec::new(),
            original_driver: GpuDriver::Nvidia,
            display_manager: DisplayManager::Sddm,
            gpu_rom: None,
            hide_kvm: true,
        }
    }

    /// Issue #92: SDDM's Xorg outlives `systemctl stop sddm` and keeps
    /// /dev/nvidia* open, so the module unload failed. The script must
    /// (1) wait for the display server to exit before killing it and
    /// (2) include the NVIDIA device nodes in the holder sweep, all before
    /// the module unload.
    #[test]
    fn start_script_waits_for_display_server_and_sweeps_nvidia_nodes() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &nvidia_sddm_config()).unwrap();

        let stop = script
            .find("systemctl stop \"$DISPLAY_MANAGER\"")
            .expect("display manager stop missing");
        let wait = script
            .find("pgrep -x \"$display_procs\"")
            .expect("display-server wait loop missing");
        let kill = script
            .find("pkill -9 -x \"$proc\"")
            .expect("compositor kill missing");
        let sweep = script
            .find("/dev/nvidia[0-9]* /dev/nvidiactl /dev/nvidia-modeset /dev/nvidia-uvm")
            .expect("nvidia nodes missing from holder sweep");
        let unload = script
            .find("modprobe -r nvidia_drm")
            .expect("nvidia unload missing");
        assert!(stop < wait, "wait loop must follow the DM stop");
        assert!(wait < kill, "kill must come after the wait");
        assert!(kill < sweep, "holder sweep must follow the kill");
        assert!(sweep < unload, "sweep must precede the module unload");
        // Diagnostics name NVIDIA holders too.
        assert!(script.contains("/dev/dri/*|/dev/kfd|/dev/nvidia*)"));
    }

    /// The NVIDIA start script must pass bash's own syntax check, like the
    /// AMD one already does.
    #[test]
    fn nvidia_start_script_is_valid_bash() {
        let tmp = tempfile::tempdir().unwrap();
        let vm = test_vm(tmp.path());
        let script = generate_start_script(&vm, &nvidia_sddm_config()).unwrap();
        let path = tmp.path().join("start.sh");
        std::fs::write(&path, &script).unwrap();
        let out = std::process::Command::new("bash")
            .args(["-n", path.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
