# vm-curator

A fast and friendly Rust TUI for managing desktop QEMU/KVM virtual machines — with 3D acceleration, GPU and physical-disk passthrough, managed virtual networks, VM import, and 130+ pre-configured OS profiles!

> ### 🎄 Happy Holidays from vm-curator!
>
> To everyone who filed an issue, sent a pull request, audited the code, packaged vm-curator for their distro, sponsored the project, or simply told a friend about it this year: **thank you, from the bottom of my heart.** This started as a personal tool for getting 3D-accelerated VMs without the ceremony, and it has grown into something far better than I could have built alone — because of you.
>
> I hope the season brings you rest, warmth, and time with the people you love. There is a lot I am excited to build in **2027**, and I can't wait to share it with you. Here's to a wonderful new year!
>
> — Mark

### Changelog

**v1.5.2** — packaging fix
- **Fix v1.5.1 failing to build with Nix**: a test needed a writable home directory, which build sandboxes do not provide. Nothing changes at runtime

**v1.5.1** — bug fixes, hardening and performance (thanks to [@frankrukatlx102-wq](https://github.com/frankrukatlx102-wq) for the audit in #117)
- **Fix Network Settings changes being discarded** (#119): `s` saves from any row, and Esc asks before throwing away unsaved changes
- **Fix PCI/GPU passthrough "Permission denied" on `/dev/vfio/N`** (#116): the launch script now gives the launching user access to the bound devices — re-save the VM's PCI Passthrough selection to pick it up
- **Fix the installer booting again after an install launch**: a Boot Options choice now applies to one launch only
- **Data-safety fixes**: deleting a running VM is blocked, reset no longer loses the disk if it fails part-way, and import refuses block devices and attaches every disk
- **Security hardening**: everything written into `launch.sh` and the root-run single-GPU scripts is escaped or allowlisted, privileged helper scripts no longer live in `/tmp`, and USB udev rules match vendor *and* product
- **Crash fixes**: malformed `launch.sh` files, non-ASCII text in the editors and very narrow terminals no longer panic; `-m 16M` is no longer read as 16 GiB
- **No more freezing**: creating a VM from an existing disk, importing, and launching run in the background behind a progress popup
- **Faster startup and lighter screens**: discovery no longer spawns `qemu-img` per disk, and the GPU status panels stopped re-probing the host ten times a second

**v1.5.0** — highlights
- **Virtual Disk Resize** (#94), **SMB shared folders for Windows guests** (#101), and a **per-VM launch log** (`<vm>/qemu.log`)
- **NixOS support**: UEFI firmware detection without libvirt, working generated scripts, and a declarative single-GPU setup module
- **Passthrough reliability**: overhauled multi-GPU VFIO binding (#25) and a far more robust single-GPU start script (#92)

Older releases and the full details of every change are in the changelog:

[Full changelog](CHANGELOG.md)

### Features

**VM Discovery & Organization**
- Automatically scans your VM library for directories containing `launch.sh` scripts
- Hierarchical organization by 16 OS families with emoji icons and 50 subcategories
- Parses QEMU launch scripts to extract configuration (emulator, memory, CPU, VGA, audio, network, disks)
- Smart categorization with configurable hierarchy patterns
- Live process monitoring — shows running VMs with status indicators
- Search and filter VMs by name

**VM Creation Wizard**
- 5-step guided wizard for creating new VMs
- 130+ pre-configured OS profiles with optimal QEMU settings (Windows, macOS, Linux, BSD, Unix, retro, and more)
- Automatic UEFI firmware detection across Linux distributions (Arch, Debian, Fedora, NixOS, etc.)
- ISO file browser for selecting installation media
- Configurable disk size/format, memory, CPU cores, and QEMU options with direct text editing and size suffixes (e.g., "8GB")
- Use existing disk images (copy or move) instead of creating new ones
- Pass a whole physical disk (NVMe/SATA/USB) through as the boot device instead of using a disk image
- Support for custom OS entries with user metadata

**VM Import Wizard**
- Import existing VMs from libvirt (virsh) XML configurations and Quickemu `.conf` files
- 5-step guided import: select source, choose VM, review compatibility warnings, configure disk handling, review and import
- Automatic OS profile detection from imported configurations
- Disk handling options: symlink, copy, or move existing disk images

**GPU Passthrough**
- **Single-GPU passthrough**: Pass your only GPU to a VM (requires TTY, stops display manager)
- **Guest driver compatibility**: Per-VM vBIOS ROM (`romfile=`) and Hide-KVM (`kvm=off`) options for AMD/NVIDIA Windows driver quirks
- **Multi-GPU passthrough**: Pass a secondary GPU while keeping the primary for the host
- **Looking Glass integration**: Near-zero latency display for multi-GPU setups with auto-launch support
- **PCI passthrough screen**: Select PCI devices (GPUs, USB controllers, NVMe) for VM passthrough
- **System setup wizard**: One-click VFIO/IOMMU configuration with initramfs regeneration

**3D Graphics Acceleration**
- Para-virtualized 3D acceleration with `virtio-vga-gl` and GTK or SDL `gl=on`
- The wizard preserves a compatible display and its options, or selects an available GTK or SDL backend

**Snapshot Management**
- Create, restore, and delete snapshots for qcow2 disk images
- Visual snapshot list with timestamps and sizes
- Background operations with progress feedback

**Physical Disk Passthrough**
- Pass whole physical disks (NVMe, SATA/HDD, USB) through to guests as raw virtio-blk devices — at creation time (wizard "Physical Disk" mode) or on existing VMs (the "Passthrough Disks" management screen)
- Safety-filtered disk picker: the host system disk, mounted disks, swap members, and LVM/LUKS/RAID members are excluded with the reason shown; selection requires an explicit typed confirmation
- Stable `/dev/disk/by-id` device paths, per-disk firmware boot index, and launch-time preflight checks (device present, read/write access with fix hints, refuses mounted partitions)

**Network Configuration**
- Network backend selection: user/SLIRP (NAT), passt, bridge, or none
- Port forwarding with presets for common services (SSH, RDP, HTTP, HTTPS, VNC)
- Bridge networking with automatic bridge detection, status checklist, and setup guidance
- Configurable network adapter models per VM
- **Virtual Network Manager** (`n` on the main menu): create, edit, start/stop, and delete managed NAT or Isolated (host-only) networks with configurable subnets and built-in DHCP — ideal for multi-VM lab topologies. Host changes run via inspectable generated `net-up.sh`/`net-down.sh` scripts with explicit sudo

**Shared Folders**
- Share host directories with VMs using virtio-9p, or QEMU's built-in SMB server for guests without a 9p driver (Windows) — the guest opens `\\10.0.2.4\qemu` directly
- Add, remove, and switch folders between 9p and SMB from the management menu; per-OS mount instructions shown in-app
- Automatic mount tag generation

**Clipboard Sharing (SPICE)**
- Bidirectional host ⇄ guest copy/paste when the display backend is `spice-app`
- The SPICE guest-agent channel is added to `launch.sh` automatically — no extra configuration
- Requires `virt-viewer`/`remote-viewer` on the host and `spice-vdagent` running in the guest:
  - Debian/Ubuntu/Kali: `sudo apt install spice-vdagent`
  - Fedora/RHEL: `sudo dnf install spice-vdagent`
  - Arch: `sudo pacman -S spice-vdagent`
  - Then enable the service (`sudo systemctl enable --now spice-vdagentd`) and reboot the guest

**USB Passthrough**
- USB device enumeration via libudev with sysfs fallback
- xHCI USB 3.0 controller with 8 ports (supports up to 8 USB 2.0 + 8 USB 3.0 devices)
- Persistent passthrough configuration
- Optional per-device firmware boot index (`b`) — passed-through USB drives can be the boot device
- Hub filtering and keyboard/mouse detection for passthrough validation

**VM Notes**
- Free-form personal notes for any VM from the management menu
- Multi-line text editor with full keyboard navigation
- Notes displayed in the main info panel and preserved across VM renames

**Launch Script Editor**
- Edit `launch.sh` scripts directly in the TUI
- Syntax-aware display with line numbers and horizontal scrolling
- Automatic QEMU configuration re-parsing after saves
- Automatic single-GPU passthrough script regeneration when applicable

**Additional Features**
- Vim-style navigation (j/k, arrows, mouse) with full clickable interface
- Multiple boot modes (normal, install, custom ISO, recovery image, floppy)
- Dynamic display backend detection per emulator (GTK, SDL, SPICE-app, VNC)
- Headless VM support (display=none) with process monitoring
- Stop/force-stop VMs (ACPI poweroff or SIGKILL)
- VM rename with persistent custom display names
- OS metadata with historical blurbs, fun facts, and multi-step installation guides
- 42+ ASCII art logos for classic and modern operating systems
- BTRFS copy-on-write auto-disable for VM directories
- First-time setup wizard for configuring the VM library directory
- Configurable settings with persistence

### Screenshots

```
 VM Curator (QEMU VM Library in ~/vm-space)
┌─────────────────────────────────────────────────────────────────────┐
│ ┌─────────────────────────┐  ┌────────────────────────────────────┐ │
│ │ VMs (35)                │  │       _    _ _           _        │ │
│ │ ──────────────────────  │  │      | |  | (_)         | |       │ │
│ │ 🪟 Microsoft            │  │      | |/\| |_ _ __   __| | ___   │ │
│ │   ▼ DOS                 │  │      \  /\  / | '_ \ / _` |/ _ \  │ │
│ │     > MS-DOS 6.22   [*] │  │       \/  \/|_|_| |_|\__,_|\___/  │ │
│ │     > Windows 3.11      │  │                                   │ │
│ │   ▼ Windows 9x          │  │   Windows 95 OSR2.5               │ │
│ │     > Windows 95        │  │   Microsoft | August 1995 | i386  │ │
│ │     > Windows 98        │  │                                   │ │
│ │ 🐧 Linux                │  │   The OS that changed everything  │ │
│ │   ▼ Debian-based        │  │   with the Start Menu, taskbar,   │ │
│ │     > Debian 12         │  │   and 32-bit computing for all.   │ │
│ │     > Ubuntu 24.04      │  │                                   │ │
│ └─────────────────────────┘  └────────────────────────────────────┘ │
├─────────────────────────────────────────────────────────────────────┤
│ [Enter] Launch  [m] Manage  [c] Create  [n] Networks  [?] Help     │
└─────────────────────────────────────────────────────────────────────┘
```

### Installation

**AUR (Arch / Arch-derived)**

```bash
# Using your preferred AUR helper
paru -S vm-curator
yay -S vm-curator
```

**Homebrew (Linux, incl. atomic distros like Bluefin/Silverblue)**

```bash
brew install mroboff/tap/vm-curator
```

Installs the prebuilt x86_64 binary from [the tap](https://github.com/mroboff/homebrew-tap); QEMU itself is not bundled (see `brew info vm-curator`).

**crates.io**

```bash
cargo install vm-curator
```

**Binary Packages**

Pre-built packages (DEB, RPM, AppImage, tarball) are available from [GitHub Releases](https://github.com/mroboff/vm-curator/releases).

**Nix / NixOS**

```bash
# Run directly without installing
nix run github:mroboff/vm-curator

# Build the package
nix build .#default
```

For NixOS, add to `/etc/nixos/configuration.nix`:
```nix
{ pkgs, ... }:
{
  environment.systemPackages = [ pkgs.vm-curator ];
}
```

**From Source**

```bash
git clone https://github.com/mroboff/vm-curator.git
cd vm-curator
cargo build --release
```

The binary will be at `target/release/vm-curator`.

**Prerequisites**
- **Required**: QEMU (`qemu-system-*` binaries), qemu-img (for disk creation and snapshots), libudev
- **Build**: a recent Rust stable toolchain (see `rust-toolchain.toml`), libudev-dev (Debian/Ubuntu) or systemd-libs (Arch/Fedora)
- **Optional**:
  - OVMF/edk2 — UEFI boot support (`edk2-ovmf` on Arch, `ovmf` on Debian/Ubuntu); not needed where QEMU's bundled edk2 firmware is used (e.g. NixOS)
  - swtpm — TPM 2.0 emulation (required for Windows 11 VMs)
  - virt-viewer — SPICE-app display backend
  - passt — passt network backend
  - dnsmasq — DHCP for managed virtual networks (nftables or iptables for NAT/isolation)
  - Looking Glass client — multi-GPU passthrough display
  - polkit — bridge networking permissions

### Usage

#### TUI Mode (default)

```bash
vm-curator
```

#### CLI Commands

```bash
# List all VMs
vm-curator list

# Launch a VM
vm-curator launch windows-95
vm-curator launch windows-95 --install    # Boot in install mode
vm-curator launch windows-95 --cdrom /path/to/image.iso

# View VM configuration
vm-curator info windows-95

# Import a VM
vm-curator  # then press 'i' for the import wizard

# Manage snapshots
vm-curator snapshot windows-95 list
vm-curator snapshot windows-95 create my-snapshot
vm-curator snapshot windows-95 restore my-snapshot
vm-curator snapshot windows-95 delete my-snapshot

# List available QEMU emulators
vm-curator emulators
```


#### Swapping Floppies or CDs During an Install

Multi-disk installs (MS-DOS, Windows 3.1/95 on floppies, multi-CD sets) need the next image swapped in while the VM is running. That happens in QEMU's own monitor, which the default GTK display exposes as a tab: in the QEMU window open **View → compatmonitor0** and type

```
change floppy0 /path/to/disk2.img      # next floppy
change ide1-cd0 /path/to/disc2.iso     # next CD-ROM
eject floppy0                          # remove the floppy
info block                             # list drive names if yours differ
```

then switch back to the **VGA** tab and continue in the guest. Start the first disk from **Boot Options → Boot with floppy image** (or **Boot with custom ISO**); the Boot Options screen shows this tip too. The monitor tab is a GTK display feature — with SDL use Ctrl+Alt+2 to reach the monitor and Ctrl+Alt+1 to return.
### Key Bindings

#### Main Menu

| Key | Action |
|-----|--------|
| `j/k` or `Down/Up` | Navigate VM list |
| `Enter` | Launch selected VM |
| `m` | Open management menu |
| `x` | Stop VM (if running) |
| `c` | Open VM creation wizard |
| `i` | Open VM import wizard |
| `s` | Open settings |
| `n` | Virtual Network Manager |
| `/` | Search/filter VMs |
| `?` | Show help |
| `PgUp/PgDn` | Scroll info panel |
| `Esc` | Back / Cancel |
| `q` | Quit |

#### VM Management

| Key | Action |
|-----|--------|
| `j/k` or `Down/Up` | Navigate menu |
| `Enter` | Select menu option |
| `1`–`9` | Jump directly to a menu option |
| `Esc` | Back |

Management menu options:
- Boot Options (normal, install, custom ISO, recovery DMG, floppy image; shows how to swap media mid-install)
- Snapshots
- USB Passthrough
- PCI Passthrough
- Passthrough Disks (whole physical disks)
- Shared Folders
- Network Settings
- Multi-GPU Passthrough (if enabled)
- Single GPU Passthrough (if enabled)
- Change Display
- 3D Acceleration (OpenGL), Memory Blobs, Vulkan (Venus), and Host Memory Window
- Edit Notes
- Resize Storage (grow the virtual disk)
- Rename VM
- Stop VM
- Reset VM (recreate disk)
- Delete VM
- Edit Raw Configuration

#### Vulkan in Linux guests

For a trusted VM, press `m` and select **Vulkan (Venus)**. This enables VirtIO GL and memory blobs together. Choose GTK or SDL first if the VM uses another display. Enabling acceleration preserves GTK and SDL options. The wizard preserves secondary GPUs when you change the primary adapter. You can switch between GTK and SDL while keeping custom GPU IDs. If vm-curator cannot resolve the launch arguments safely, it leaves the script unchanged. Disable OpenGL before switching to a backend without GL support. Changes take effect on the next full VM start. In the creation wizard, press Space on **Vulkan**.

**Host Memory Window** defaults to `8G`. Press Enter in management or use the arrow keys in the wizard to cycle through sizes from `256M` to `16G`. Toggling Venus preserves imported power-of-two window sizes outside that range. Turning off Venus leaves blobs and OpenGL enabled. Turning off OpenGL disables all three.

[QEMU's VirtIO GPU guide](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html) lists the requirements. Use a Vulkan-capable host GPU, Linux 6.13+, virglrenderer 1.0+, and QEMU with `virtio-vga-gl` support for `hostmem`, `blob`, and `venus`. The guest needs Linux 5.16+ and Mesa 24.2+. Install the Mesa Venus driver and Vulkan tools using the guest distribution’s package manager. Run `vulkaninfo --summary` and check for the Venus driver. A CPU renderer such as llvmpipe alone indicates software rendering.

#### Create Wizard

| Key | Action |
|-----|--------|
| `j/k` or `Down/Up` | Navigate fields |
| `←/→` | Adjust / toggle the focused field |
| `Tab` | Edit the focused value as text (where supported) |
| `Enter` | Continue to next step |
| `Esc` | Previous step / cancel |

### Configuration

Settings are stored in `~/.config/vm-curator/config.toml` and can be edited via the Settings screen (`s` key).

```toml
# VM library location
vm_library_path = "~/vm-space"

# Default values for new VMs
default_memory_mb = 4096
default_cpu_cores = 2
default_disk_size_gb = 64
default_display = "gtk"      # gtk, sdl, spice-app, vnc
default_enable_kvm = true
# default_iso_path = "/path/to/isos"   # Directory the ISO browser opens in (omit = home)
# default_window_size = "1440x900"     # Initial VM window size (omit = VM default)

# Behavior
confirm_before_launch = true

# Multi-GPU passthrough (Looking Glass)
enable_multi_gpu_passthrough = false
default_ivshmem_size_mb = 64
show_gpu_warnings = true
looking_glass_client_path = ""       # Path to Looking Glass client
looking_glass_auto_launch = true     # Auto-launch client when VM starts

# Single GPU passthrough
single_gpu_enabled = false
single_gpu_auto_tty = false          # Experimental: auto switch TTY
single_gpu_dm_override = ""          # Override display manager detection
```

### VM Library Structure

VMs are expected in your library directory (default `~/vm-space/`) with this structure:

```
~/vm-space/
├── windows-95/
│   ├── launch.sh      # QEMU launch script (required)
│   ├── disk.qcow2     # Disk image (qcow2 recommended for snapshots)
│   └── qemu.log       # Output of the last launch (command + stdout/stderr); qemu.log.old = the one before
├── linux-debian/
│   ├── launch.sh
│   ├── disk.qcow2
│   └── install.iso    # Optional: installation media
└── macos-tiger/
    ├── launch.sh
    └── disk.qcow2
```

The `launch.sh` script should invoke QEMU. VM Curator parses this script to extract configuration and can generate new scripts via the creation wizard.

### OS Profiles

The creation wizard includes 130+ pre-configured profiles organized into 16 OS families:

**Microsoft**: DOS, Windows 1.x–3.x, Windows 95/98/ME, Windows NT/2000/XP/Vista, Windows 7/8/10/11, Server editions

**Apple**: Classic Mac OS (System 6–9), Mac OS X PowerPC (Cheetah–Tiger), Mac OS X Intel (Leopard–El Capitan), macOS (Sierra–Tahoe)

**Linux**: Arch, Manjaro, EndeavourOS, Garuda, CachyOS, Debian, Ubuntu, Mint, Pop!_OS, Fedora, RHEL, Rocky, Alma, Bazzite, openSUSE, Slackware, Gentoo, Void, NixOS, Alpine, and more

**BSD**: FreeBSD, GhostBSD, OpenBSD, NetBSD, DragonFly BSD

**Unix**: Solaris, OpenIndiana, illumos, HP-UX, IRIX, MINIX, QNX

**IBM**: OS/2, eComStation, ArcaOS, AIX

**Commodore**: AmigaOS, AROS, MorphOS

**Be / Haiku**: BeOS, Haiku

**NeXT**: NeXTSTEP, OpenStep

**Research**: Plan 9, 9front, Inferno

**Alternative**: SerenityOS, Redox, TempleOS, KolibriOS, MenuetOS, ReactOS

**Retro**: Atari TOS, CP/M, FreeDOS, DR-DOS, GEOS, RISC OS

**Mobile**: Android-x86, LineageOS, Bliss OS

**Infrastructure**: pfSense, OPNsense, OpenWrt, TrueNAS, Proxmox, ESXi

**Utilities**: GParted, Clonezilla, Memtest86+

**Other**: Catch-all for uncategorized VMs

Each profile includes optimal QEMU settings for that OS (emulator, machine type, CPU model, VGA, audio, network, disk interface, and more).

### Metadata Customization

**OS Information**: Override or add OS metadata in `~/.config/vm-curator/metadata/`:

```toml
# ~/.config/vm-curator/metadata/my-os.toml
[my-custom-os]
name = "My Custom OS"
publisher = "My Company"
release_date = "2024-01-01"
architecture = "x86_64"

[my-custom-os.blurb]
short = "A brief description"
long = "A longer description with history and details."

[my-custom-os.fun_facts]
facts = ["Fact 1", "Fact 2"]
```

**ASCII Art**: Add custom ASCII art in `~/.config/vm-curator/ascii/`.

**QEMU Profiles**: Override profiles in `~/.config/vm-curator/qemu_profiles.toml`.

### Dependencies

- **Runtime**: QEMU with a windowed display backend, qemu-img, libudev. Distro packages split QEMU, so make sure you have the full one:
  - Fedora/RHEL: `sudo dnf install qemu-system-x86 qemu-img edk2-ovmf swtpm` — `qemu-system-x86` (not `-core`) is what pulls in the GTK/SDL/SPICE display and audio modules; the RPM package depends on it
  - Debian/Ubuntu: `sudo apt install qemu-system-x86 qemu-system-gui qemu-utils ovmf swtpm` — `qemu-system-gui` holds the display and audio backends and is only *recommended* by `qemu-system-x86`
  - Arch: `sudo pacman -S qemu-desktop edk2-ovmf swtpm`
  - If the Change Display screen offers only `vnc`/`none`, that's the sign QEMU was installed without its GUI modules
- **Build**: a recent Rust stable toolchain (see `rust-toolchain.toml`), libudev-dev (Debian/Ubuntu) or systemd-libs (Arch)
- **Optional**: OVMF/edk2 (UEFI), swtpm (Windows 11 TPM), virt-viewer (SPICE-app), passt (networking), dnsmasq + nftables/iptables (managed virtual networks), Looking Glass client (multi-GPU), polkit (bridge networking), hwdata / pci.ids (exact PCI device names in the passthrough screens)

### Cross-Distribution Compatibility

VM Curator automatically detects OVMF/UEFI firmware as matched CODE+VARS pairs (preferring 4M builds, including Fedora's qcow2-format firmware) across Linux distributions:
- Arch Linux: `/usr/share/edk2/x64/OVMF_CODE.4m.fd`
- Debian/Ubuntu: `/usr/share/OVMF/OVMF_CODE_4M.fd`
- Fedora/RHEL: `/usr/share/edk2/ovmf/OVMF_CODE_4M.qcow2`
- NixOS and any other host without an FHS OVMF package: the edk2 firmware QEMU bundles in its own data directory (`qemu-system-x86_64 -L help`) — no libvirt required
- And more...

**Single-GPU passthrough on NixOS**: the one-time system setup (Settings → *Run Setup*) does not write to `/etc` or regenerate an initramfs on NixOS. It writes a ready-to-import module to `~/.config/vm-curator/single-gpu-vfio.nix` (IOMMU kernel params for your CPU, VFIO modules, `softdep`/`vfio_pci` options); copy it into your configuration repository, add it to `imports`, `nixos-rebuild switch`, reboot. The runtime `single-gpu-start.sh`/`-restore.sh` scripts work unchanged (they use `systemctl stop display-manager`, which is the NixOS unit name).

To pin a specific firmware build, or on a host whose firmware lives somewhere unusual, set `VM_CURATOR_OVMF_DIR` to a directory containing a CODE+VARS pair (`OVMF_CODE*.fd`/`OVMF_VARS*.fd` or QEMU's `edk2-x86_64-code.fd`/`edk2-i386-vars.fd`). It is checked before every built-in path. On NixOS, for example: `VM_CURATOR_OVMF_DIR="${pkgs.OVMF.fd}/FV"`.

---

### Troubleshooting

**`launch.sh` hangs at "Binding PCI devices to vfio-pci..."**

Re-run with verbose output to see exactly which device hangs:

```bash
VM_CURATOR_DEBUG=1 ./launch.sh
```

The most common causes:

1. **Active host driver on the GPU.** On hybrid laptops with a MUX switch, leaving both GPUs enabled means the host's `nvidia` driver is actively using the discrete GPU. Unbinding it then blocks in the kernel until the driver releases. Fix: disable the discrete GPU on the host (MUX off, or blacklist `nvidia`/`nouveau`, or early-bind via kernel cmdline `vfio-pci.ids=<vendor:device>`) before launching the VM.
2. **IOMMU group has unbound siblings.** If the GPU and its audio function (or any other non-bridge device) share an IOMMU group, all of them must be passed through together. Open the PCI Passthrough screen (`p` from the VM management menu), select the GPU, and press `a` to auto-include every group sibling. vm-curator now does this automatically when you toggle a device, but VMs created with older builds may need the `a` keybinding once.

To inspect your IOMMU group layout:

```bash
ls /sys/kernel/iommu_groups/*/devices
```



Contributions are welcome! If you find a bug or have an idea for an improvement, feel free to open an issue or submit a Pull Request.

**Help Wanted: ASCII Art**
As a TUI application, `vm-curator` relies on visual flair to stand out. I am specifically looking for help with:
* **Logo/Banner Art:** A cool ASCII banner for the startup screen.
* **Iconography:** Small, recognizable ASCII/block character icons for the TUI menus (e.g., stylized hard drives, network cards, or GPU icons).

If you have a knack for terminal aesthetics, your PRs are highly appreciated!

### Support & Maintenance Status

**`vm-curator`** was built to solve a specific, painful problem: getting high-performance, 3D-accelerated Linux VMs (via QEMU) without the overhead and complexity of `libvirt` or `virt-manager`.

This is a **personal passion project** that I am sharing with the community. While I use this tool daily and will fix critical bugs as I encounter them, please note:

* **Development Pace:** This project is maintained in my spare time. Feature requests will be considered but are not guaranteed.
* **The "As-Is" Philosophy:** The goal is a lean, transparent TUI. I prioritize stability and performance over comprehensive enterprise feature parity.

**If this tool saved you time or helped you get 3D Acceleration working without having to resort to passthrough:**

If you'd like to say thanks, you can support the project below. **Donations are a "thank you" for existing work, not a payment for future support.**

* **[GitHub Sponsors](https://github.com/sponsors/mroboff):** Best for one-time contributions (Goes to the RTX-Pro 6000 fund!)
* **[Ko-fi](https://ko-fi.com/mroboff):** Buy me a coffee (or a generic energy drink).

---

### License

MIT
