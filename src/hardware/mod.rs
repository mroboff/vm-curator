pub mod block;
pub(crate) mod cache;
pub mod multi_gpu;
pub mod pci;
pub mod single_gpu;
pub mod usb;

pub use block::{enumerate_block_devices, BlockDevice};

pub use multi_gpu::LookingGlassConfig;
pub use pci::{
    check_multi_gpu_passthrough_status, check_multi_gpu_passthrough_status_cached,
    enumerate_pci_devices, find_gpu_audio_pair, find_iommu_group_devices,
    generate_passthrough_args, is_valid_pci_address, MultiGpuPassthroughStatus, PciDevice,
};
pub use single_gpu::{
    check_single_gpu_support, check_single_gpu_support_cached, load_config, save_config,
    scripts_exist, SingleGpuConfig, SingleGpuSupport,
};

// Library-only exports — used by external GUI consumers, not the binary.
#[allow(unused_imports)]
pub use single_gpu::{DisplayManager, GpuDriver};
pub use usb::{
    enumerate_usb_devices, install_udev_rules, UdevInstallResult, UsbDevice, UsbVersion,
};
