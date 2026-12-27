//! PCI Device Enumeration and GPU Passthrough Support
//!
//! This module handles PCI device discovery, GPU detection, and VFIO passthrough
//! configuration for GPU passthrough scenarios with Looking Glass support.

use anyhow::{Context, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// PCI device class codes
pub mod class_codes {
    /// VGA-compatible controller
    pub const VGA_COMPATIBLE: u32 = 0x030000;
    /// 3D controller (non-VGA)
    pub const CONTROLLER_3D: u32 = 0x030200;
    /// Display controller
    pub const DISPLAY_CONTROLLER: u32 = 0x038000;
    /// Audio device
    pub const AUDIO_DEVICE: u32 = 0x040300;
    /// USB controller
    pub const USB_CONTROLLER: u32 = 0x0c0300;
    /// Network controller (Ethernet)
    pub const NETWORK_CONTROLLER: u32 = 0x020000;
    /// NVMe controller
    pub const NVME_CONTROLLER: u32 = 0x010802;
    /// SATA controller
    pub const SATA_CONTROLLER: u32 = 0x010600;
    /// Serial controller
    pub const SERIAL_CONTROLLER: u32 = 0x070000;

    // Infrastructure devices (typically not useful for passthrough)
    /// Host bridge
    pub const HOST_BRIDGE: u32 = 0x060000;
    /// ISA bridge
    pub const ISA_BRIDGE: u32 = 0x060100;
    /// PCI bridge
    pub const PCI_BRIDGE: u32 = 0x060400;
    /// PCI-to-PCI bridge (subtractive decode)
    pub const PCI_BRIDGE_SUB: u32 = 0x060401;
    /// Other bridge
    pub const OTHER_BRIDGE: u32 = 0x068000;
    /// SMBus controller
    pub const SMBUS: u32 = 0x0c0500;
    /// Signal processing controller
    pub const SIGNAL_PROC: u32 = 0x118000;
    /// Encryption controller
    pub const ENCRYPTION: u32 = 0x108000;
    /// Non-essential instrumentation
    pub const INSTRUMENTATION: u32 = 0x130000;
}

/// Known AMD APU (integrated GPU) PCI device IDs, Carrizo through Strix Point.
/// Used by [`PciDevice::is_integrated_gpu`] to warn before single-GPU
/// passthrough of an iGPU. Best-effort: an APU missing from this list simply
/// produces no warning.
const AMD_APU_DEVICE_IDS: &[u16] = &[
    0x9874, // Carrizo
    0x98e4, // Stoney Ridge
    0x15dd, // Raven Ridge (Vega 8/11)
    0x15d8, // Picasso
    0x1636, // Renoir
    0x164c, // Lucienne
    0x1638, // Cezanne
    0x15e7, // Barcelo
    0x163f, // Van Gogh (Steam Deck)
    0x1435, // Sephiroth (Steam Deck OLED)
    0x1681, // Rembrandt (Radeon 680M/660M)
    0x1506, // Mendocino
    0x164e, // Raphael (Ryzen 7000 desktop iGPU)
    0x13c0, // Granite Ridge (Ryzen 9000 desktop iGPU)
    0x15bf, // Phoenix / Hawk Point (Radeon 780M)
    0x15c8, // Phoenix2 (Radeon 760M)
    0x150e, // Strix Point (Radeon 890M)
];

/// Represents a PCI device discovered on the system
#[derive(Debug, Clone)]
pub struct PciDevice {
    /// PCI address in format "0000:01:00.0"
    pub address: String,
    /// Vendor ID (e.g., 0x10de for NVIDIA)
    pub vendor_id: u16,
    /// Device ID (reserved for future use with PCI ID database lookup)
    #[allow(dead_code)]
    pub device_id: u16,
    /// PCI class code (e.g., 0x030000 for VGA)
    pub class_code: u32,
    /// Human-readable vendor name
    pub vendor_name: String,
    /// Human-readable device name
    pub device_name: String,
    /// Current kernel driver (e.g., "nvidia", "vfio-pci")
    pub driver: Option<String>,
    /// IOMMU group number
    pub iommu_group: Option<u32>,
    /// Whether this is the boot VGA device
    pub is_boot_vga: bool,
    /// Subsystem vendor ID (reserved for future use)
    #[allow(dead_code)]
    pub subsystem_vendor_id: u16,
    /// Subsystem device ID (reserved for future use)
    #[allow(dead_code)]
    pub subsystem_device_id: u16,
}

impl PciDevice {
    /// Check if this is a GPU device (VGA, 3D controller, or display controller)
    pub fn is_gpu(&self) -> bool {
        let class_base = self.class_code & 0xFFFF00;
        class_base == class_codes::VGA_COMPATIBLE
            || class_base == class_codes::CONTROLLER_3D
            || class_base == class_codes::DISPLAY_CONTROLLER
    }

    /// Check if this is a VGA-compatible controller
    pub fn is_vga(&self) -> bool {
        (self.class_code & 0xFFFF00) == class_codes::VGA_COMPATIBLE
    }

    /// Check if this is an audio device (likely GPU audio companion)
    pub fn is_audio(&self) -> bool {
        (self.class_code & 0xFFFF00) == class_codes::AUDIO_DEVICE
    }

    /// Check if this is a USB controller
    pub fn is_usb_controller(&self) -> bool {
        (self.class_code & 0xFFFF00) == class_codes::USB_CONTROLLER
    }

    /// Check if this is a network controller
    pub fn is_network_controller(&self) -> bool {
        (self.class_code & 0xFFFF00) == class_codes::NETWORK_CONTROLLER
    }

    /// Check if this is a storage controller (NVMe, SATA)
    pub fn is_storage_controller(&self) -> bool {
        let class_base = self.class_code & 0xFFFF00;
        class_base == class_codes::NVME_CONTROLLER
            || class_base == class_codes::SATA_CONTROLLER
            || (self.class_code & 0xFF0000) == 0x010000 // Mass storage controller class
    }

    /// Check if this is an infrastructure device (bridge, SMBus, etc.)
    pub fn is_infrastructure(&self) -> bool {
        let class_base = self.class_code & 0xFFFF00;
        let class_main = self.class_code & 0xFF0000;
        // Bridge devices (class 06)
        class_main == 0x060000
            // SMBus
            || class_base == class_codes::SMBUS
            // Signal processing
            || class_base == class_codes::SIGNAL_PROC
            // Encryption controller (typically platform security)
            || class_base == class_codes::ENCRYPTION
            // Non-essential instrumentation
            || class_base == class_codes::INSTRUMENTATION
    }

    /// Check if this device is a good candidate for non-GPU passthrough
    /// (USB controllers, network cards, storage controllers, audio devices)
    pub fn is_passthrough_candidate(&self) -> bool {
        !self.is_infrastructure()
            && !self.is_gpu()
            && self.iommu_group.is_some()
            && (self.is_usb_controller()
                || self.is_network_controller()
                || self.is_storage_controller()
                || self.is_audio())
    }

    /// Check if this is an NVIDIA device
    pub fn is_nvidia(&self) -> bool {
        self.vendor_id == 0x10de
    }

    /// Check if this is an AMD/ATI device
    pub fn is_amd(&self) -> bool {
        self.vendor_id == 0x1002
    }

    /// Check if this is an Intel device
    pub fn is_intel(&self) -> bool {
        self.vendor_id == 0x8086
    }

    /// Best-effort check whether this GPU is an integrated GPU (APU/iGPU).
    ///
    /// Integrated GPUs are far riskier for single-GPU passthrough: they have no
    /// FLR, unbinding them can hard-hang or power off the host (issue #61), and
    /// guest video usually needs a vBIOS carved out of the machine's own BIOS
    /// image. Detection fails open — an unrecognized device produces no warning.
    pub fn is_integrated_gpu(&self) -> bool {
        if !self.is_gpu() {
            return false;
        }
        // Intel iGPUs always sit at 00:02.0; discrete Arc cards live behind a
        // PCIe root port at another address.
        if self.is_intel() {
            return self.address.ends_with(":00:02.0");
        }
        if self.is_amd() {
            return AMD_APU_DEVICE_IDS.contains(&self.device_id);
        }
        false
    }

    /// Get a display string for this device
    pub fn display_name(&self) -> String {
        if !self.device_name.is_empty() {
            if !self.vendor_name.is_empty() {
                format!("{} {}", self.vendor_name, self.device_name)
            } else {
                self.device_name.clone()
            }
        } else {
            format!("PCI Device {:04x}:{:04x}", self.vendor_id, self.device_id)
        }
    }

    /// Get short vendor name
    pub fn short_vendor(&self) -> &str {
        if self.is_nvidia() {
            "NVIDIA"
        } else if self.is_amd() {
            "AMD"
        } else if self.is_intel() {
            "Intel"
        } else if !self.vendor_name.is_empty() {
            &self.vendor_name
        } else {
            "Unknown"
        }
    }

    /// Get the device class description
    pub fn class_description(&self) -> &str {
        let class_base = self.class_code & 0xFFFF00;
        match class_base {
            class_codes::VGA_COMPATIBLE => "VGA Controller",
            class_codes::CONTROLLER_3D => "3D Controller",
            class_codes::DISPLAY_CONTROLLER => "Display Controller",
            class_codes::AUDIO_DEVICE => "Audio Device",
            class_codes::USB_CONTROLLER => "USB Controller",
            class_codes::NETWORK_CONTROLLER => "Network Controller",
            class_codes::NVME_CONTROLLER => "NVMe Controller",
            class_codes::SATA_CONTROLLER => "SATA Controller",
            class_codes::SERIAL_CONTROLLER => "Serial Controller",
            class_codes::HOST_BRIDGE => "Host Bridge",
            class_codes::ISA_BRIDGE => "ISA Bridge",
            class_codes::PCI_BRIDGE | class_codes::PCI_BRIDGE_SUB => "PCI Bridge",
            class_codes::OTHER_BRIDGE => "Bridge Device",
            class_codes::SMBUS => "SMBus Controller",
            class_codes::SIGNAL_PROC => "Signal Processor",
            class_codes::ENCRYPTION => "Encryption Controller",
            _ => "PCI Device",
        }
    }

    /// Check if the device is bound to vfio-pci driver
    pub fn is_vfio_bound(&self) -> bool {
        self.driver
            .as_ref()
            .map(|d| d == "vfio-pci")
            .unwrap_or(false)
    }

    /// Check if passthrough is possible (not boot VGA, has IOMMU group)
    #[allow(dead_code)]
    pub fn can_passthrough(&self) -> bool {
        !self.is_boot_vga && self.iommu_group.is_some()
    }

    /// Check if this device can be used for single GPU passthrough
    /// Returns true for boot VGA devices with IOMMU group (requires special handling)
    pub fn can_single_gpu_passthrough(&self) -> bool {
        self.is_boot_vga && self.is_gpu() && self.iommu_group.is_some()
    }

    /// Generate QEMU vfio-pci passthrough arguments
    ///
    /// Note: x-vga=on is NOT used because it's incompatible with modern NVIDIA GPUs
    /// (RTX 4xxx series and newer). The GPU will output to its physical display ports
    /// without needing this legacy VGA compatibility flag.
    pub fn to_qemu_args(&self, is_primary_gpu: bool) -> Vec<String> {
        let mut args = vec!["-device".to_string()];

        let mut device_str = format!("vfio-pci,host={}", self.address);

        // For GPUs with companion audio devices (same IOMMU group), use multifunction
        // to present them as a single multi-function device
        if is_primary_gpu && self.is_gpu() {
            device_str.push_str(",multifunction=on");
        }

        args.push(device_str);
        args
    }
}

/// Status of multi-GPU passthrough prerequisites
#[derive(Debug, Clone)]
pub struct MultiGpuPassthroughStatus {
    /// IOMMU is enabled in kernel
    pub iommu_enabled: bool,
    /// VFIO modules are loaded
    pub vfio_loaded: bool,
    /// Number of available GPUs (excluding boot VGA)
    pub available_gpus: usize,
    /// List of GPUs that can be passed through
    pub passthrough_gpus: Vec<PciDevice>,
    /// Boot VGA device (cannot be passed through)
    pub boot_vga: Option<PciDevice>,
    /// Error messages for any failed checks
    pub errors: Vec<String>,
    /// Warning messages
    pub warnings: Vec<String>,
}

impl MultiGpuPassthroughStatus {
    /// Check if all prerequisites are met for GPU passthrough
    pub fn is_ready(&self) -> bool {
        self.iommu_enabled && self.vfio_loaded && !self.passthrough_gpus.is_empty()
    }

    /// Get a summary status message
    pub fn summary(&self) -> String {
        if self.is_ready() {
            format!(
                "Ready ({} GPU{} available)",
                self.passthrough_gpus.len(),
                if self.passthrough_gpus.len() == 1 {
                    ""
                } else {
                    "s"
                }
            )
        } else {
            let mut issues = Vec::new();
            if !self.iommu_enabled {
                issues.push("IOMMU disabled");
            }
            if !self.vfio_loaded {
                issues.push("VFIO not loaded");
            }
            if self.passthrough_gpus.is_empty() {
                issues.push("No passthrough GPUs");
            }
            format!("Not ready: {}", issues.join(", "))
        }
    }
}

/// Enumerate all PCI devices on the system
pub fn enumerate_pci_devices() -> Result<Vec<PciDevice>> {
    let pci_path = Path::new("/sys/bus/pci/devices");

    if !pci_path.exists() {
        return Ok(Vec::new());
    }

    let mut devices = Vec::new();

    for entry in fs::read_dir(pci_path)? {
        let entry = entry?;
        let path = entry.path();
        let address = entry.file_name().to_string_lossy().to_string();

        if let Ok(device) = read_pci_device(&path, &address) {
            devices.push(device);
        }
    }

    // Sort by address for consistent display
    devices.sort_by(|a, b| a.address.cmp(&b.address));

    Ok(devices)
}

/// Read a single PCI device from sysfs
fn read_pci_device(path: &Path, address: &str) -> Result<PciDevice> {
    let vendor_id = read_sysfs_hex_u16(path, "vendor")?;
    let device_id = read_sysfs_hex_u16(path, "device")?;
    let class_code = read_sysfs_hex_u32(path, "class")?;
    let subsystem_vendor_id = read_sysfs_hex_u16(path, "subsystem_vendor").unwrap_or(0);
    let subsystem_device_id = read_sysfs_hex_u16(path, "subsystem_device").unwrap_or(0);

    // Get driver binding
    let driver = read_driver_binding(path);

    // Get IOMMU group
    let iommu_group = read_iommu_group(path);

    // Check if boot VGA
    let is_boot_vga = read_sysfs_bool(path, "boot_vga");

    // Look up device names from PCI IDs database or use basic descriptions
    let (vendor_name, device_name) = get_pci_names(vendor_id, device_id, class_code);

    Ok(PciDevice {
        address: address.to_string(),
        vendor_id,
        device_id,
        class_code,
        vendor_name,
        device_name,
        driver,
        iommu_group,
        is_boot_vga,
        subsystem_vendor_id,
        subsystem_device_id,
    })
}

/// Read hex value from sysfs as u16
fn read_sysfs_hex_u16(path: &Path, attr: &str) -> Result<u16> {
    let value =
        fs::read_to_string(path.join(attr)).with_context(|| format!("Failed to read {}", attr))?;
    let value = value.trim().trim_start_matches("0x");
    u16::from_str_radix(value, 16).context("Failed to parse hex value")
}

/// Read hex value from sysfs as u32
fn read_sysfs_hex_u32(path: &Path, attr: &str) -> Result<u32> {
    let value =
        fs::read_to_string(path.join(attr)).with_context(|| format!("Failed to read {}", attr))?;
    let value = value.trim().trim_start_matches("0x");
    u32::from_str_radix(value, 16).context("Failed to parse hex value")
}

/// Read boolean from sysfs (1 = true, 0 = false)
fn read_sysfs_bool(path: &Path, attr: &str) -> bool {
    fs::read_to_string(path.join(attr))
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// Read driver binding from sysfs
fn read_driver_binding(path: &Path) -> Option<String> {
    let driver_link = path.join("driver");
    if driver_link.exists() {
        fs::read_link(&driver_link)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
    } else {
        None
    }
}

/// Read IOMMU group from sysfs
fn read_iommu_group(path: &Path) -> Option<u32> {
    let iommu_link = path.join("iommu_group");
    if iommu_link.exists() {
        fs::read_link(&iommu_link).ok().and_then(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.parse().ok())
        })
    } else {
        None
    }
}

/// Get PCI vendor and device names
fn get_pci_names(vendor_id: u16, device_id: u16, class_code: u32) -> (String, String) {
    let db = pci_ids_db();
    get_pci_names_with(db.as_ref(), vendor_id, device_id, class_code)
}

/// [`get_pci_names`] with an explicit (possibly absent) `pci.ids` database.
///
/// Resolution order for the device name: the host's `pci.ids` (what `lspci`
/// prints — authoritative, covers every variant), then the small built-in
/// table, then the PCI class description. The built-in table alone misnamed
/// cards (an RTX 3060 shown as a 3060 Ti, #91).
fn get_pci_names_with(
    db: Option<&PciIdsDb>,
    vendor_id: u16,
    device_id: u16,
    class_code: u32,
) -> (String, String) {
    // Short vendor names read better in the TUI than pci.ids' legal names
    // ("NVIDIA Corporation", "Advanced Micro Devices, Inc. [AMD/ATI]").
    let short_vendor = match vendor_id {
        0x10de => "NVIDIA",
        0x1002 => "AMD/ATI",
        0x8086 => "Intel",
        0x1022 => "AMD",
        0x14e4 => "Broadcom",
        0x10ec => "Realtek",
        0x1b4b => "Marvell",
        0x144d => "Samsung",
        0x15b7 => "SanDisk",
        0x1987 => "Phison",
        0x1c5c => "SK hynix",
        0x126f => "Silicon Motion",
        0x1e0f => "KIOXIA",
        _ => "",
    };
    let vendor_name = if short_vendor.is_empty() {
        db.and_then(|d| d.vendor(vendor_id)).unwrap_or_default()
    } else {
        short_vendor.to_string()
    };

    let device_name = db
        .and_then(|d| d.device(vendor_id, device_id))
        .map(|name| marketing_name(&name))
        .or_else(|| get_known_device_name(vendor_id, device_id))
        .unwrap_or_else(|| get_class_description(class_code).to_string());

    (vendor_name, device_name)
}

/// `pci.ids` names GPUs as `<chip> [<marketing name>]`, e.g.
/// `GA106 [GeForce RTX 3060 Lite Hash Rate]`. The bracketed part is what
/// users recognise, so prefer it when present.
fn marketing_name(full: &str) -> String {
    if let (Some(open), Some(close)) = (full.rfind('['), full.rfind(']')) {
        if open < close {
            let inner = full[open + 1..close].trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    full.trim().to_string()
}

/// Where distros install the PCI ID database (hwdata / pciutils).
const PCI_IDS_PATHS: &[&str] = &[
    "/usr/share/hwdata/pci.ids",                   // Fedora, Arch, openSUSE
    "/usr/share/misc/pci.ids",                     // Debian, Ubuntu
    "/usr/share/pci.ids",                          // some pciutils builds
    "/run/current-system/sw/share/hwdata/pci.ids", // NixOS with hwdata
    "/var/lib/pciutils/pci.ids",
];

/// Parsed subset of `pci.ids`: vendor names and (vendor, device) names.
/// Subsystem lines are ignored.
#[derive(Debug, Default)]
struct PciIdsDb {
    vendors: std::collections::HashMap<u16, String>,
    devices: std::collections::HashMap<(u16, u16), String>,
}

impl PciIdsDb {
    /// Parse `pci.ids` text. Tolerant: unknown lines are skipped.
    fn parse(text: &str) -> Self {
        let mut db = Self::default();
        let mut current_vendor: Option<u16> = None;
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with("\t\t") {
                continue; // subsystem entry
            }
            if let Some(rest) = line.strip_prefix('\t') {
                // Device line: "<devid>  <name>"
                let Some(vendor) = current_vendor else {
                    continue;
                };
                if let Some((id, name)) = split_id_line(rest) {
                    db.devices.insert((vendor, id), name);
                }
            } else if line.starts_with('C') {
                // Class section ("C 03  Display controller") ends the vendor list.
                current_vendor = None;
            } else if let Some((id, name)) = split_id_line(line) {
                current_vendor = Some(id);
                db.vendors.insert(id, name);
            }
        }
        db
    }

    fn vendor(&self, vendor_id: u16) -> Option<String> {
        self.vendors.get(&vendor_id).cloned()
    }

    fn device(&self, vendor_id: u16, device_id: u16) -> Option<String> {
        self.devices.get(&(vendor_id, device_id)).cloned()
    }
}

/// "2504  GA106 [GeForce RTX 3060 Lite Hash Rate]" → (0x2504, name)
fn split_id_line(line: &str) -> Option<(u16, String)> {
    let (id, name) = line.split_once("  ")?;
    let id = u16::from_str_radix(id.trim(), 16).ok()?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some((id, name.to_string()))
}

/// The host's `pci.ids`, loaded once. `None` when no copy is installed.
fn pci_ids_db() -> &'static Option<PciIdsDb> {
    static DB: std::sync::OnceLock<Option<PciIdsDb>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        PCI_IDS_PATHS
            .iter()
            .find_map(|p| fs::read_to_string(p).ok())
            .map(|text| PciIdsDb::parse(&text))
    })
}

/// Built-in names for common GPUs, used only when the host has no `pci.ids`.
///
/// Every entry is verified against upstream `pci.ids`. Several IDs map to a
/// family rather than one SKU (AMD reuses one ID across XT/XTX/GRE), so the
/// name lists the variants instead of guessing one (#91).
fn get_known_device_name(vendor_id: u16, device_id: u16) -> Option<String> {
    // Common NVIDIA GPUs
    if vendor_id == 0x10de {
        let name = match device_id {
            // RTX 50 series (Blackwell)
            0x2b85 => "GeForce RTX 5090",
            0x2b87 => "GeForce RTX 5090 D",
            0x2c02 => "GeForce RTX 5080",
            0x2c05 => "GeForce RTX 5070 Ti",
            0x2c09 | 0x2f04 => "GeForce RTX 5070",
            0x2d04 => "GeForce RTX 5060 Ti",
            0x2d05 | 0x2f06 => "GeForce RTX 5060",
            // RTX 40 series (Ada)
            0x2684 => "GeForce RTX 4090",
            0x2702 => "GeForce RTX 4080 SUPER",
            0x2704 => "GeForce RTX 4080",
            0x2705 => "GeForce RTX 4070 Ti SUPER",
            0x2782 => "GeForce RTX 4070 Ti",
            0x2783 => "GeForce RTX 4070 SUPER",
            0x2786 => "GeForce RTX 4070",
            0x2803 => "GeForce RTX 4060 Ti",
            0x2805 => "GeForce RTX 4060 Ti 16GB",
            0x2882 => "GeForce RTX 4060",
            // RTX 30 series (Ampere)
            0x2204 => "GeForce RTX 3090",
            0x2206 => "GeForce RTX 3080",
            0x2208 => "GeForce RTX 3080 Ti",
            0x220a => "GeForce RTX 3080 12GB",
            0x2216 => "GeForce RTX 3080 Lite Hash Rate",
            0x2484 => "GeForce RTX 3070",
            0x2488 => "GeForce RTX 3070 Lite Hash Rate",
            0x2486 => "GeForce RTX 3060 Ti",
            0x2489 => "GeForce RTX 3060 Ti Lite Hash Rate",
            0x2503 | 0x2544 => "GeForce RTX 3060",
            0x2504 => "GeForce RTX 3060 Lite Hash Rate",
            0x2507 => "GeForce RTX 3050",
            // RTX 20 series (Turing)
            0x1e04 => "GeForce RTX 2080 Ti",
            0x1e07 => "GeForce RTX 2080 Ti Rev. A",
            0x1e82 => "GeForce RTX 2080",
            0x1e87 => "GeForce RTX 2080 Rev. A",
            0x1e84 => "GeForce RTX 2070 SUPER",
            0x1f02 => "GeForce RTX 2070",
            0x1f07 => "GeForce RTX 2070 Rev. A",
            0x1f06 | 0x1f42 | 0x1f47 => "GeForce RTX 2060 SUPER",
            0x1e89 | 0x1f08 => "GeForce RTX 2060",
            0x1f03 => "GeForce RTX 2060 12GB",
            // Audio devices
            0x10f9 | 0x10f8 | 0x10f7 | 0x228b | 0x22bd => "HD Audio Controller",
            _ => return None,
        };
        return Some(name.to_string());
    }

    // Common AMD GPUs
    if vendor_id == 0x1002 {
        let name = match device_id {
            // RX 9000 series (RDNA 4)
            0x7550 => "Radeon RX 9070 XT / 9070 / 9070 GRE",
            0x7590 => "Radeon RX 9060 XT / 9050",
            // RX 7000 series (RDNA 3)
            0x744c => "Radeon RX 7900 XTX / 7900 XT / 7900 GRE",
            0x7448 => "Radeon Pro W7900",
            0x747e => "Radeon RX 7800 XT / 7700 XT",
            0x7470 => "Radeon PRO W7700",
            0x7480 => "Radeon RX 7600 / 7600 XT",
            // RX 6000 series (RDNA 2)
            0x73bf => "Radeon RX 6900 XT / 6800 XT / 6800",
            0x73a5 => "Radeon RX 6950 XT",
            0x73df => "Radeon RX 6700 XT / 6750 XT",
            0x73ff => "Radeon RX 6600 / 6600 XT",
            0x73ef => "Radeon RX 6650 XT",
            // RX 5000 series (RDNA)
            0x731f => "Radeon RX 5700 XT / 5700 / 5600 XT",
            0x7340 => "Radeon RX 5500 / 5500 XT",
            // Audio devices
            0xab38 | 0xab28 => "HD Audio Controller",
            _ => return None,
        };
        return Some(name.to_string());
    }

    None
}

/// Get class description from class code
fn get_class_description(class_code: u32) -> &'static str {
    // NVMe is a full 24-bit class (01:08:02); the masked match below never
    // hits it, so check the exact value first.
    if class_code == class_codes::NVME_CONTROLLER {
        return "NVMe Controller";
    }
    let class_base = class_code & 0xFFFF00;
    match class_base {
        class_codes::VGA_COMPATIBLE => "VGA Controller",
        class_codes::CONTROLLER_3D => "3D Controller",
        class_codes::DISPLAY_CONTROLLER => "Display Controller",
        class_codes::AUDIO_DEVICE => "Audio Device",
        class_codes::USB_CONTROLLER => "USB Controller",
        class_codes::NETWORK_CONTROLLER => "Network Controller",
        class_codes::NVME_CONTROLLER => "NVMe Controller",
        _ => {
            let class_high = (class_code >> 16) & 0xFF;
            match class_high {
                0x01 => "Storage Controller",
                0x02 => "Network Controller",
                0x03 => "Display Controller",
                0x04 => "Multimedia Controller",
                0x05 => "Memory Controller",
                0x06 => "Bridge",
                0x07 => "Communication Controller",
                0x08 => "System Peripheral",
                0x09 => "Input Device",
                0x0a => "Docking Station",
                0x0b => "Processor",
                0x0c => "Serial Bus Controller",
                0x0d => "Wireless Controller",
                0x0e => "Intelligent I/O",
                0x0f => "Satellite Controller",
                0x10 => "Encryption Controller",
                0x11 => "Signal Processing",
                _ => "Unknown Device",
            }
        }
    }
}

/// [`check_multi_gpu_passthrough_status`] for status panels drawn every
/// frame; see [`TtlCache`](super::cache::TtlCache).
pub fn check_multi_gpu_passthrough_status_cached() -> std::sync::Arc<MultiGpuPassthroughStatus> {
    static CACHE: super::cache::TtlCache<MultiGpuPassthroughStatus> = super::cache::TtlCache::new();
    CACHE.get_or(super::cache::STATUS_TTL, check_multi_gpu_passthrough_status)
}

/// Check multi-GPU passthrough prerequisites
pub fn check_multi_gpu_passthrough_status() -> MultiGpuPassthroughStatus {
    let mut status = MultiGpuPassthroughStatus {
        iommu_enabled: false,
        vfio_loaded: false,
        available_gpus: 0,
        passthrough_gpus: Vec::new(),
        boot_vga: None,
        errors: Vec::new(),
        warnings: Vec::new(),
    };

    // Check IOMMU
    status.iommu_enabled = check_iommu_enabled();
    if !status.iommu_enabled {
        status.errors.push(
            "IOMMU is not enabled. Add intel_iommu=on or amd_iommu=on to kernel parameters."
                .to_string(),
        );
    }

    // Check VFIO modules
    status.vfio_loaded = check_vfio_modules();
    if !status.vfio_loaded {
        status
            .errors
            .push("VFIO modules not loaded. Run: sudo modprobe vfio-pci".to_string());
    }

    // Enumerate GPUs
    if let Ok(devices) = enumerate_pci_devices() {
        for device in devices {
            if device.is_gpu() {
                if device.is_boot_vga {
                    status.boot_vga = Some(device);
                } else if device.iommu_group.is_some() {
                    status.passthrough_gpus.push(device);
                } else {
                    status.warnings.push(format!(
                        "GPU {} has no IOMMU group - passthrough not possible",
                        device.address
                    ));
                }
            }
        }
    }

    status.available_gpus = status.passthrough_gpus.len();

    if status.available_gpus == 0 && status.boot_vga.is_some() {
        status.errors.push(
            "Only one GPU found (boot VGA). Need a secondary GPU for passthrough.".to_string(),
        );
    }

    status
}

/// Check if IOMMU is enabled
fn check_iommu_enabled() -> bool {
    // Check for IOMMU groups directory
    let iommu_groups = Path::new("/sys/kernel/iommu_groups");
    if !iommu_groups.exists() {
        return false;
    }

    // Check if there are any groups
    if let Ok(entries) = fs::read_dir(iommu_groups) {
        return entries.count() > 0;
    }

    false
}

/// Check if VFIO modules are loaded
fn check_vfio_modules() -> bool {
    // Check /proc/modules for vfio-pci
    if let Ok(modules) = fs::read_to_string("/proc/modules") {
        // vfio_pci is the kernel module name (underscore not hyphen)
        return modules.contains("vfio_pci") || modules.contains("vfio-pci");
    }

    // Alternative: check if vfio-pci driver exists in sysfs
    Path::new("/sys/bus/pci/drivers/vfio-pci").exists()
}

/// Find devices in the same IOMMU group as the given device
pub fn find_iommu_group_devices(device: &PciDevice) -> Vec<PciDevice> {
    let Some(group) = device.iommu_group else {
        return Vec::new();
    };

    let group_path = PathBuf::from(format!("/sys/kernel/iommu_groups/{}/devices", group));

    if !group_path.exists() {
        return Vec::new();
    }

    let mut devices = Vec::new();

    if let Ok(entries) = fs::read_dir(&group_path) {
        for entry in entries.flatten() {
            let address = entry.file_name().to_string_lossy().to_string();
            let device_path = PathBuf::from("/sys/bus/pci/devices").join(&address);

            if let Ok(dev) = read_pci_device(&device_path, &address) {
                devices.push(dev);
            }
        }
    }

    devices
}

/// Find the audio device paired with a GPU (same IOMMU group or adjacent address)
pub fn find_gpu_audio_pair(gpu: &PciDevice, all_devices: &[PciDevice]) -> Option<PciDevice> {
    // First, check IOMMU group for audio device
    if gpu.iommu_group.is_some() {
        let group_devices = find_iommu_group_devices(gpu);
        for dev in group_devices {
            if dev.is_audio() && dev.address != gpu.address {
                return Some(dev);
            }
        }
    }

    // Check for adjacent addresses (e.g., 01:00.0 GPU, 01:00.1 audio)
    // Parse the GPU address
    let parts: Vec<&str> = gpu.address.split('.').collect();
    if parts.len() == 2 {
        let base = parts[0];
        // Look for function 1 (audio is typically function 1)
        let audio_addr = format!("{}.1", base);

        for dev in all_devices {
            if dev.address == audio_addr && dev.is_audio() {
                return Some(dev.clone());
            }
        }
    }

    None
}

/// True for a full PCI address as sysfs prints it (`0000:01:00.0`). Addresses
/// are read back out of launch.sh and written into scripts that run as root,
/// so anything else is refused rather than quoted.
pub fn is_valid_pci_address(addr: &str) -> bool {
    let b = addr.as_bytes();
    b.len() == 12
        && b.iter().enumerate().all(|(i, &c)| match i {
            4 | 7 => c == b':',
            10 => c == b'.',
            11 => (b'0'..=b'7').contains(&c),
            _ => c.is_ascii_hexdigit(),
        })
}

/// Generate QEMU arguments for PCI passthrough
pub fn generate_passthrough_args(devices: &[PciDevice]) -> Vec<String> {
    let mut args = Vec::new();

    // Find primary GPU (first VGA device)
    let primary_gpu_idx = devices.iter().position(|d| d.is_vga());

    for (i, device) in devices.iter().enumerate() {
        let is_primary = Some(i) == primary_gpu_idx;
        args.extend(device.to_qemu_args(is_primary));
    }

    args
}

#[cfg(test)]
#[path = "tests/pci.rs"]
mod tests;
