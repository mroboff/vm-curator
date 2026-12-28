//! Wizard and import state types, extracted from app.rs so they can be
//! exposed via the library target without pulling in the TUI (ratatui/crossterm).

use crate::vm::qemu_config::{PortForward, PortProtocol};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Disk image format to create for new VMs
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskImageFormat {
    #[default]
    Qcow2,
    Raw,
}

impl DiskImageFormat {
    /// Format name accepted by `qemu-img`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2",
            Self::Raw => "raw",
        }
    }

    /// File extension used for newly-created or imported disks.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2",
            Self::Raw => "raw",
        }
    }

    /// Short label for compact UI summaries.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2",
            Self::Raw => "raw",
        }
    }

    /// Human-readable description for format selection UI.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2 (copy-on-write, snapshots supported)",
            Self::Raw => "raw (plain disk image, no snapshots)",
        }
    }

    /// Human-readable storage behavior summary.
    #[must_use]
    pub fn storage_description(self) -> &'static str {
        match self {
            Self::Qcow2 => "Expandable (only uses space as needed)",
            Self::Raw => "Plain sparse file (guest sees full size)",
        }
    }

    /// Compact summary for confirmation screens.
    #[must_use]
    pub fn summary(self) -> &'static str {
        match self {
            Self::Qcow2 => "qcow2 (expandable)",
            Self::Raw => "raw (no snapshots)",
        }
    }

    /// Alternate between the supported creation formats.
    #[must_use]
    pub fn toggle(self) -> Self {
        match self {
            Self::Qcow2 => Self::Raw,
            Self::Raw => Self::Qcow2,
        }
    }

    /// Map a `qemu-img info` format string into a supported wizard format.
    #[must_use]
    pub fn from_qemu_format(format: &str) -> Option<Self> {
        match format.to_lowercase().as_str() {
            "qcow2" | "qcow" => Some(Self::Qcow2),
            "raw" => Some(Self::Raw),
            _ => None,
        }
    }

    /// Infer the disk format from a path extension.
    #[must_use]
    pub fn from_path(path: &Path) -> Option<Self> {
        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }

    #[must_use]
    fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_lowercase().as_str() {
            "qcow2" | "qcow" => Some(Self::Qcow2),
            "raw" | "img" => Some(Self::Raw),
            _ => None,
        }
    }
}

/// Action to take with an existing disk when using it for a new VM
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiskAction {
    #[default]
    Copy,
    Move,
}

/// Steps in the VM creation wizard
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum WizardStep {
    /// Step 1: Select name and OS type
    #[default]
    SelectOs,
    /// Step 2: Select ISO file
    SelectIso,
    /// Step 3: Configure disk settings
    ConfigureDisk,
    /// Step 4: Configure QEMU settings
    ConfigureQemu,
    /// Step 5: Review and confirm
    Confirm,
}

impl WizardStep {
    /// Get the step number (1-5)
    pub fn number(&self) -> u8 {
        match self {
            WizardStep::SelectOs => 1,
            WizardStep::SelectIso => 2,
            WizardStep::ConfigureDisk => 3,
            WizardStep::ConfigureQemu => 4,
            WizardStep::Confirm => 5,
        }
    }

    /// Get the step title
    pub fn title(&self) -> &'static str {
        match self {
            WizardStep::SelectOs => "Select Operating System",
            WizardStep::SelectIso => "Select Install Media",
            WizardStep::ConfigureDisk => "Configure Disk",
            WizardStep::ConfigureQemu => "Configure QEMU",
            WizardStep::Confirm => "Review & Create",
        }
    }

    /// Move to the next step
    pub fn next(&self) -> Option<WizardStep> {
        match self {
            WizardStep::SelectOs => Some(WizardStep::SelectIso),
            WizardStep::SelectIso => Some(WizardStep::ConfigureDisk),
            WizardStep::ConfigureDisk => Some(WizardStep::ConfigureQemu),
            WizardStep::ConfigureQemu => Some(WizardStep::Confirm),
            WizardStep::Confirm => None,
        }
    }

    /// Move to the previous step
    pub fn prev(&self) -> Option<WizardStep> {
        match self {
            WizardStep::SelectOs => None,
            WizardStep::SelectIso => Some(WizardStep::SelectOs),
            WizardStep::ConfigureDisk => Some(WizardStep::SelectIso),
            WizardStep::ConfigureQemu => Some(WizardStep::ConfigureDisk),
            WizardStep::Confirm => Some(WizardStep::ConfigureQemu),
        }
    }
}

/// QEMU configuration settings for the wizard
#[derive(Debug, Clone)]
pub struct WizardQemuConfig {
    /// QEMU emulator command
    pub emulator: String,
    /// RAM in megabytes
    pub memory_mb: u32,
    /// CPU cores
    pub cpu_cores: u32,
    /// CPU model (host, qemu64, pentium, etc.)
    pub cpu_model: Option<String>,
    /// Machine type (q35, pc, etc.)
    pub machine: Option<String>,
    /// Graphics adapter
    pub vga: String,
    /// Audio devices
    pub audio: Vec<String>,
    /// Network adapter model
    pub network_model: String,
    /// Disk interface
    pub disk_interface: String,
    /// Enable KVM acceleration
    pub enable_kvm: bool,
    /// VirtIO graphics mode. Use change_graphics to update VGA and display together.
    pub graphics: crate::vm::graphics::Graphics,
    /// Original GL device from a profile, including QEMU-specific options.
    pub profile_gl_device: Option<String>,
    /// Non-GL adapter in extra_args replaced by an explicit wizard selection.
    pub profile_primary_device: Option<String>,
    /// UEFI boot mode
    pub uefi: bool,
    /// TPM emulation
    pub tpm: bool,
    /// RTC uses local time (for Windows)
    pub rtc_localtime: bool,
    /// USB tablet for mouse
    pub usb_tablet: bool,
    /// Display output
    pub display: String,
    /// Network backend
    pub network_backend: String,
    /// Port forwarding rules (user & passt backends)
    pub port_forwards: Vec<PortForward>,
    /// Bridge name when backend is "bridge"
    pub bridge_name: Option<String>,
    /// Custom MAC address for the NIC (canonical aa:bb:cc:dd:ee:ff form)
    pub mac_address: Option<String>,
    /// Additional QEMU arguments
    pub extra_args: Vec<String>,
    /// BIOS/ROM file path (for classic Mac and other systems needing custom firmware)
    pub bios_path: Option<PathBuf>,
}

impl Default for WizardQemuConfig {
    fn default() -> Self {
        Self {
            emulator: "qemu-system-x86_64".to_string(),
            memory_mb: 2048,
            cpu_cores: 2,
            cpu_model: Some("host".to_string()),
            machine: Some("q35".to_string()),
            vga: "std".to_string(),
            audio: vec!["intel-hda".to_string(), "hda-duplex".to_string()],
            network_model: "e1000".to_string(),
            disk_interface: "ide".to_string(),
            enable_kvm: true,
            graphics: Default::default(),
            profile_gl_device: None,
            profile_primary_device: None,
            uefi: false,
            tpm: false,
            rtc_localtime: false,
            usb_tablet: true,
            display: "gtk".to_string(),
            network_backend: "user".to_string(),
            port_forwards: Vec::new(),
            bridge_name: None,
            mac_address: None,
            extra_args: Vec::new(),
            bios_path: None,
        }
    }
}

impl WizardQemuConfig {
    /// A non-VGA GPU can coexist with the separately selected VGA adapter.
    pub fn has_non_vga_gpu(&self) -> bool {
        self.profile_gl_device
            .as_deref()
            .is_some_and(|model| model.starts_with("virtio-gpu-gl"))
    }

    pub fn graphics_device(&self) -> String {
        self.graphics
            .profile_device(self.profile_gl_device.as_deref())
    }

    fn disable_graphics(&mut self) {
        self.graphics = Default::default();
        self.display = crate::vm::graphics::display_with_gl(&self.display, false);
        if !self.has_non_vga_gpu()
            && (self.profile_primary_device.is_some()
                || crate::vm::graphics::has_vga_device(&self.extra_args))
        {
            self.vga = "none".into();
        }
    }

    /// Keep the original profile device available if the user cycles back to "none".
    pub fn set_vga(&mut self, vga: String) {
        if vga != "virtio" && self.graphics.enabled() && !self.has_non_vga_gpu() {
            self.disable_graphics();
        }
        self.vga = vga;
    }

    pub fn set_display(&mut self, display: String) {
        self.display = display;
        if !crate::vm::graphics::supports_gl(&self.display) && self.graphics.enabled() {
            self.disable_graphics();
        }
    }

    pub fn change_graphics(&mut self, change: crate::vm::graphics::Change) {
        self.change_graphics_with_displays(change, None)
            .expect("GTK and SDL are available as defaults without detection");
    }

    pub(crate) fn change_graphics_with_displays(
        &mut self,
        change: crate::vm::graphics::Change,
        detected: Option<&[String]>,
    ) -> Result<()> {
        use crate::vm::graphics::supports_gl;
        let next = self.graphics.changed(change);
        if next.enabled() {
            let available = |name: &str| detected.is_none_or(|list| list.iter().any(|d| d == name));
            let backend = self.display.split(',').next().unwrap_or_default();
            if !supports_gl(backend) || !available(backend) {
                self.display = ["sdl", "gtk"]
                    .into_iter()
                    .find(|name| available(name))
                    .ok_or_else(|| anyhow::anyhow!("This QEMU build offers neither GTK nor SDL"))?
                    .into();
            }
            if !self.has_non_vga_gpu() {
                self.vga = "virtio".into();
            }
            self.graphics = next;
        } else if self.graphics.enabled() {
            self.disable_graphics();
        }
        Ok(())
    }

    /// Create from a QEMU profile
    pub fn from_profile(profile: &crate::metadata::QemuProfile) -> Self {
        use crate::vm::graphics::{filter_video_args, Graphics};
        let mut graphics = Graphics::Off;
        let mut profile_gl_device = None;
        let mut profile_primary_device = None;
        let mut display = profile.display.clone();
        let extra_args = filter_video_args(&profile.extra_args, |flag, value| match flag {
            "-device" => {
                let Some(mode) = Graphics::profile_mode(value) else {
                    // Prefer the VGA adapter regardless of device ordering. With
                    // -vga none the first non-VGA GPU can also be the primary.
                    if crate::vm::graphics::is_vga_device(value)
                        || (profile.vga == "none" && profile_primary_device.is_none())
                    {
                        profile_primary_device = Some(value.to_owned());
                    }
                    return false;
                };
                if profile_gl_device.is_some() {
                    return false;
                }
                graphics = mode;
                profile_gl_device = Some(value.to_owned());
                true
            }
            "-display" if crate::vm::graphics::supports_gl(value) => {
                display = value.to_owned();
                true
            }
            _ => false,
        });
        let non_vga = profile_gl_device
            .as_deref()
            .is_some_and(|model| model.starts_with("virtio-gpu-gl"));
        // A managed GL adapter already owns the graphics slot. All other
        // devices in the profile are independent of its mode and window size.
        if graphics.enabled() {
            profile_primary_device = None;
        }

        Self {
            emulator: profile.emulator.clone(),
            memory_mb: profile.memory_mb,
            cpu_cores: profile.cpu_cores,
            cpu_model: profile.cpu_model.clone(),
            machine: profile.machine.clone(),
            vga: if graphics.enabled() && !non_vga {
                "virtio".into()
            } else if profile_primary_device.is_some() {
                "none".into()
            } else {
                profile.vga.clone()
            },
            audio: profile.audio.clone(),
            network_model: profile.network_model.clone(),
            disk_interface: profile.disk_interface.clone(),
            enable_kvm: profile.enable_kvm,
            graphics,
            profile_gl_device,
            profile_primary_device,
            uefi: profile.uefi,
            tpm: profile.tpm,
            rtc_localtime: profile.rtc_localtime,
            usb_tablet: profile.usb_tablet,
            display,
            network_backend: profile.network_backend.clone(),
            port_forwards: Vec::new(),
            bridge_name: None,
            mac_address: None,
            extra_args,
            bios_path: None,
        }
    }
}

/// Custom OS entry for when user selects "Other"
///
/// Some fields below are `#[allow(dead_code)]`: they are captured by the entry
/// form but not yet consumed, reserved for the planned "save custom OS to user
/// metadata" feature. They are intentional, not dead.
#[derive(Debug, Clone, Default)]
pub struct CustomOsEntry {
    pub id: String,
    pub name: String,
    pub publisher: String,
    #[allow(dead_code)]
    pub release_date: Option<String>,
    pub architecture: String,
    #[allow(dead_code)]
    pub short_blurb: String,
    #[allow(dead_code)]
    pub long_blurb: String,
    #[allow(dead_code)]
    pub fun_facts: Vec<String>,
    pub base_profile: String,
    #[allow(dead_code)]
    pub save_to_user: bool,
}

/// Fields that can be edited in the wizard
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum WizardField {
    VmName,
    OsFilter,
    DiskSize,
    MemoryMb,
    CpuCores,
    MacAddress,
    CustomOsId,
    CustomOsName,
    CustomOsPublisher,
    CustomOsReleaseDate,
    CustomOsShortBlurb,
}

/// Where the new VM's system disk comes from
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WizardDiskSource {
    /// Create a fresh disk image in the VM directory
    #[default]
    NewImage,
    /// Copy/move an existing disk image file into the VM directory
    ExistingImage,
    /// Pass through a whole physical disk (destructive for its contents)
    PhysicalDevice,
}

impl WizardDiskSource {
    pub fn next(self) -> Self {
        match self {
            Self::NewImage => Self::ExistingImage,
            Self::ExistingImage => Self::PhysicalDevice,
            Self::PhysicalDevice => Self::NewImage,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::NewImage => Self::PhysicalDevice,
            Self::ExistingImage => Self::NewImage,
            Self::PhysicalDevice => Self::ExistingImage,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NewImage => "Create New",
            Self::ExistingImage => "Use Existing",
            Self::PhysicalDevice => "Physical Disk",
        }
    }
}

/// State for the VM creation wizard
#[derive(Debug, Clone)]
pub struct CreateWizardState {
    pub step: WizardStep,
    pub vm_name: String,
    pub folder_name: String,
    pub selected_os: Option<String>,
    pub custom_os: Option<CustomOsEntry>,
    pub iso_path: Option<PathBuf>,
    pub is_recovery_image: bool,
    pub iso_downloading: bool,
    pub iso_download_progress: f32,
    pub disk_size_gb: u32,
    pub disk_source: WizardDiskSource,
    pub existing_disk_path: Option<PathBuf>,
    pub existing_disk_action: DiskAction,
    pub physical_disk: Option<crate::hardware::BlockDevice>,
    pub bios_rom_path: Option<PathBuf>,
    pub floppy_path: Option<PathBuf>,
    pub qemu_config: WizardQemuConfig,
    pub auto_launch: bool,
    pub field_focus: usize,
    // Reserved for planned scroll/category-aware OS picker UI; not read yet.
    #[allow(dead_code)]
    pub os_list_scroll: usize,
    pub os_filter: String,
    #[allow(dead_code)]
    pub selected_category: usize,
    pub expanded_categories: Vec<String>,
    pub os_list_selected: usize,
    pub error_message: Option<String>,
    pub editing_field: Option<WizardField>,
    pub wizard_edit_buffer: String,
}

impl Default for CreateWizardState {
    fn default() -> Self {
        Self {
            step: WizardStep::SelectOs,
            vm_name: String::new(),
            folder_name: String::new(),
            selected_os: None,
            custom_os: None,
            iso_path: None,
            is_recovery_image: false,
            iso_downloading: false,
            iso_download_progress: 0.0,
            disk_size_gb: 32,
            disk_source: WizardDiskSource::default(),
            existing_disk_path: None,
            existing_disk_action: DiskAction::Copy,
            physical_disk: None,
            bios_rom_path: None,
            floppy_path: None,
            qemu_config: WizardQemuConfig::default(),
            auto_launch: true,
            field_focus: 0,
            os_list_scroll: 0,
            os_filter: String::new(),
            selected_category: 0,
            expanded_categories: vec!["windows".to_string(), "linux".to_string()],
            os_list_selected: 0,
            error_message: None,
            editing_field: None,
            wizard_edit_buffer: String::new(),
        }
    }
}

impl CreateWizardState {
    pub fn generate_folder_name(display_name: &str) -> String {
        display_name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn update_folder_name(&mut self, library_path: &std::path::Path) {
        let base_name = if let Some(ref os_id) = self.selected_os {
            os_id.clone()
        } else {
            Self::generate_folder_name(&self.vm_name)
        };
        self.folder_name = Self::find_available_folder_name(library_path, &base_name);
    }

    pub fn find_available_folder_name(library_path: &std::path::Path, base_name: &str) -> String {
        let first_candidate = library_path.join(base_name);
        if !first_candidate.exists() {
            return base_name.to_string();
        }
        for suffix in 2..=1000 {
            let candidate_name = format!("{}-{}", base_name, suffix);
            let candidate_path = library_path.join(&candidate_name);
            if !candidate_path.exists() {
                return candidate_name;
            }
        }
        format!("{}-error-too-many-vms", base_name)
    }

    pub fn apply_profile(&mut self, profile: &crate::metadata::QemuProfile) {
        self.disk_size_gb = profile.disk_size_gb;
        self.qemu_config = WizardQemuConfig::from_profile(profile);
    }

    pub fn can_proceed(&self) -> Result<(), String> {
        match self.step {
            WizardStep::SelectOs => {
                if self.vm_name.trim().is_empty() {
                    return Err("Please enter a VM name".to_string());
                }
                if self.selected_os.is_none() && self.custom_os.is_none() {
                    return Err("Please select an operating system".to_string());
                }
                Ok(())
            }
            WizardStep::SelectIso => Ok(()),
            WizardStep::ConfigureDisk => {
                match self.disk_source {
                    WizardDiskSource::ExistingImage => match &self.existing_disk_path {
                        None => return Err("Please select an existing disk".to_string()),
                        Some(path) => {
                            if !path.exists() {
                                return Err(format!("Disk file not found: {}", path.display()));
                            }
                        }
                    },
                    WizardDiskSource::NewImage => {
                        if self.disk_size_gb == 0 {
                            return Err("Disk size must be greater than 0".to_string());
                        }
                        if self.disk_size_gb > 10000 {
                            return Err("Disk size cannot exceed 10TB".to_string());
                        }
                    }
                    WizardDiskSource::PhysicalDevice => {
                        let Some(disk) = &self.physical_disk else {
                            return Err("Please select a physical disk".to_string());
                        };
                        if !disk.dev_path.exists() {
                            return Err(format!(
                                "Physical disk not found: {}",
                                disk.dev_path.display()
                            ));
                        }
                        // Physical passthrough targets x86 machine types only
                        if let Some(machine) = &self.qemu_config.machine {
                            if machine.starts_with("q800") || machine.starts_with("mac99") {
                                return Err("Physical disk passthrough is not supported for this \
                                     machine type"
                                    .to_string());
                            }
                        }
                    }
                }
                Ok(())
            }
            WizardStep::ConfigureQemu => {
                if self.qemu_config.memory_mb == 0 {
                    return Err("Memory must be greater than 0".to_string());
                }
                if self.qemu_config.cpu_cores == 0 {
                    return Err("CPU cores must be greater than 0".to_string());
                }
                Ok(())
            }
            WizardStep::Confirm => Ok(()),
        }
    }

    pub fn toggle_category(&mut self, category: &str) {
        if let Some(pos) = self.expanded_categories.iter().position(|c| c == category) {
            self.expanded_categories.remove(pos);
        } else {
            self.expanded_categories.push(category.to_string());
        }
    }

    pub fn is_category_expanded(&self, category: &str) -> bool {
        self.expanded_categories.iter().any(|c| c == category)
    }
}

/// Create/edit form state for the Virtual Network Manager screen
#[derive(Debug, Clone)]
pub struct VNetEditorState {
    /// Some(name) when editing an existing network (name is then read-only);
    /// None when creating a new one.
    pub original_name: Option<String>,
    pub name: String,
    pub kind: crate::vnet::VNetKind,
    pub subnet: String,
    pub dhcp: bool,
    /// Focused row: see the `FIELD_*` constants (name, type, subnet, DHCP,
    /// and the `[ Save ] [ Cancel ]` button row).
    pub field_focus: usize,
    /// On the button row: false = Save highlighted, true = Cancel (#100).
    pub action_cancel: bool,
    /// True while a text field is being edited
    pub editing: bool,
    pub edit_buffer: String,
    pub error: Option<String>,
}

impl VNetEditorState {
    pub const FIELD_NAME: usize = 0;
    pub const FIELD_TYPE: usize = 1;
    pub const FIELD_SUBNET: usize = 2;
    pub const FIELD_DHCP: usize = 3;
    /// The `[ Save ] [ Cancel ]` row — a visible way to finish the form (#100).
    pub const FIELD_ACTIONS: usize = 4;
    pub const FIELD_COUNT: usize = 5;

    pub fn new_network() -> Self {
        Self {
            original_name: None,
            name: String::new(),
            kind: crate::vnet::VNetKind::Nat,
            subnet: "192.168.150.0/24".to_string(),
            dhcp: true,
            field_focus: Self::FIELD_NAME,
            action_cancel: false,
            editing: false,
            edit_buffer: String::new(),
            error: None,
        }
    }

    pub fn edit(net: &crate::vnet::VirtualNetwork) -> Self {
        Self {
            original_name: Some(net.name.clone()),
            name: net.name.clone(),
            kind: net.kind,
            subnet: net.subnet.clone(),
            dhcp: net.dhcp,
            field_focus: Self::FIELD_TYPE,
            action_cancel: false,
            editing: false,
            edit_buffer: String::new(),
            error: None,
        }
    }
}

/// State for network settings editing screen
#[derive(Debug, Clone)]
pub struct NetworkSettingsState {
    pub model: String,
    pub backend: String,
    pub bridge_name: Option<String>,
    pub port_forwards: Vec<PortForward>,
    pub mac_address: Option<String>,
    pub mac_edit_buffer: String,
    pub editing_mac: bool,
    pub selected_field: usize,
    pub editing_port_forwards: bool,
    pub pf_selected: usize,
    pub adding_pf: Option<AddingPortForward>,
    /// The settings as they were when the screen opened (see
    /// [`Self::snapshot`]); `None` means "not tracked".
    pub saved: Option<NetworkSettingsSnapshot>,
    /// Set after a first Esc with unsaved changes; a second Esc discards.
    pub confirm_discard: bool,
}

/// The values the Network Settings screen writes to `launch.sh`:
/// model, backend, bridge, port forwards, MAC address.
pub type NetworkSettingsSnapshot = (
    String,
    String,
    Option<String>,
    Vec<PortForward>,
    Option<String>,
);

impl NetworkSettingsState {
    /// The values that Save would write.
    pub fn snapshot(&self) -> NetworkSettingsSnapshot {
        (
            self.model.clone(),
            self.backend.clone(),
            self.bridge_name.clone(),
            self.port_forwards.clone(),
            self.mac_address.clone(),
        )
    }

    /// Whether the screen holds changes that have not been written yet.
    pub fn has_unsaved_changes(&self) -> bool {
        self.saved
            .as_ref()
            .is_some_and(|saved| *saved != self.snapshot())
    }
}

/// State when adding a new port forward rule
#[derive(Debug, Clone)]
pub struct AddingPortForward {
    pub step: AddPfStep,
    pub protocol: PortProtocol,
    pub host_port_input: String,
    pub guest_port_input: String,
}

/// Steps when adding a port forward
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddPfStep {
    Protocol,
    HostPort,
    GuestPort,
}

// =========================================================================
// VM Import Wizard Types
// =========================================================================

/// Source type for VM import
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportSource {
    Libvirt,
    Quickemu,
}

/// Disk handling action during import
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportDiskAction {
    #[default]
    Symlink,
    Copy,
    Move,
}

/// Steps in the import wizard
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ImportStep {
    #[default]
    SelectSource,
    SelectVm,
    CompatibilityWarnings,
    ConfigureDisk,
    ReviewAndImport,
}

/// A VM discovered from an external source that can be imported
#[derive(Debug, Clone)]
pub struct ImportableVm {
    pub name: String,
    pub config_path: PathBuf,
    pub source: ImportSource,
    pub qemu_config: WizardQemuConfig,
    pub disk_paths: Vec<PathBuf>,
    pub detected_os_profile: Option<String>,
    pub import_notes: Vec<String>,
    pub disks_readable: Vec<bool>,
}

/// State for the VM import wizard
#[derive(Debug, Clone)]
pub struct ImportWizardState {
    pub step: ImportStep,
    pub source: Option<ImportSource>,
    pub discovered_vms: Vec<ImportableVm>,
    pub selected_vm_index: usize,
    pub selected_vm: Option<ImportableVm>,
    pub vm_name: String,
    pub folder_name: String,
    pub disk_action: ImportDiskAction,
    pub field_focus: usize,
    pub error_message: Option<String>,
    pub editing_name: bool,
    pub warnings_acknowledged: bool,
}

impl Default for ImportWizardState {
    fn default() -> Self {
        Self {
            step: ImportStep::SelectSource,
            source: None,
            discovered_vms: Vec::new(),
            selected_vm_index: 0,
            selected_vm: None,
            vm_name: String::new(),
            folder_name: String::new(),
            disk_action: ImportDiskAction::Symlink,
            field_focus: 0,
            error_message: None,
            editing_name: false,
            warnings_acknowledged: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_image_format_strings_match_qemu_and_filenames() {
        assert_eq!(DiskImageFormat::Qcow2.as_str(), "qcow2");
        assert_eq!(DiskImageFormat::Qcow2.extension(), "qcow2");
        assert_eq!(DiskImageFormat::Raw.as_str(), "raw");
        assert_eq!(DiskImageFormat::Raw.extension(), "raw");
    }

    #[test]
    fn disk_image_format_toggles_between_supported_formats() {
        assert_eq!(DiskImageFormat::Qcow2.toggle(), DiskImageFormat::Raw);
        assert_eq!(DiskImageFormat::Raw.toggle(), DiskImageFormat::Qcow2);
    }

    #[test]
    fn disk_image_format_parses_qemu_formats_case_insensitively() {
        assert_eq!(
            DiskImageFormat::from_qemu_format("QCOW2"),
            Some(DiskImageFormat::Qcow2)
        );
        assert_eq!(
            DiskImageFormat::from_qemu_format("qcow"),
            Some(DiskImageFormat::Qcow2)
        );
        assert_eq!(
            DiskImageFormat::from_qemu_format("RAW"),
            Some(DiskImageFormat::Raw)
        );
        assert_eq!(DiskImageFormat::from_qemu_format("vmdk"), None);
    }

    #[test]
    fn disk_image_format_parses_supported_extensions() {
        assert_eq!(
            DiskImageFormat::from_path(Path::new("/vms/debian.QCOW2")),
            Some(DiskImageFormat::Qcow2)
        );
        assert_eq!(
            DiskImageFormat::from_path(Path::new("/vms/debian.img")),
            Some(DiskImageFormat::Raw)
        );
        assert_eq!(
            DiskImageFormat::from_path(Path::new("/vms/debian.vmdk")),
            None
        );
    }
}
