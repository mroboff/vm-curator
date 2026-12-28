//! VirtIO graphics modes shared by the creation wizard and launch script editor.
use anyhow::{ensure, Result};
use regex::Regex;
use std::sync::LazyLock;

const SIZES: [&str; 7] = ["256M", "512M", "1G", "2G", "4G", "8G", "16G"];
const DEFAULT_SIZE: &str = "8G";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Graphics {
    #[default]
    Off,
    OpenGl,
    OpenGlWithWindow(HostMemory),
    BlobsWithoutWindow,
    Blobs(HostMemory),
    Venus(HostMemory),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostMemory(&'static str);

// PCI BAR sizes are powers of two. Keep the UI presets separate from
// imported sizes so toggling Venus never rounds a custom window to a preset.
impl HostMemory {
    const UNITS: [&'static str; 7] = ["", "K", "M", "G", "T", "P", "E"];

    fn bytes(value: &str) -> Option<u64> {
        if let Some(hex) = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))
        {
            return u64::from_str_radix(hex, 16).ok();
        }
        let digits = value.trim_end_matches(char::is_alphabetic);
        let suffix = &value[digits.len()..];
        let unit = Self::UNITS
            .iter()
            .position(|s| s.eq_ignore_ascii_case(suffix))?;
        digits.parse::<u64>().ok()?.checked_mul(1u64 << (unit * 10))
    }

    fn from_bytes(bytes: u64) -> Option<Self> {
        static LABELS: LazyLock<[String; 64]> = LazyLock::new(|| {
            std::array::from_fn(|power| {
                format!("{}{}", 1u64 << (power % 10), HostMemory::UNITS[power / 10])
            })
        });
        if !bytes.is_power_of_two() {
            return None;
        }
        Some(Self(&LABELS[bytes.trailing_zeros() as usize]))
    }
}

fn parse_switch(value: &str) -> Option<bool> {
    match value {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    OpenGl,
    Blobs,
    Venus,
    Resize(i32),
}

fn managed_option(option: &str) -> bool {
    matches!(
        option.split_once('='),
        Some(("hostmem" | "blob" | "venus", _))
    )
}

impl Graphics {
    pub fn enabled(self) -> bool {
        self != Self::Off
    }

    pub fn hostmem(self) -> Option<&'static str> {
        match self {
            Self::OpenGlWithWindow(size) | Self::Blobs(size) | Self::Venus(size) => Some(size.0),
            _ => None,
        }
    }

    pub fn blobs(self) -> bool {
        matches!(
            self,
            Self::BlobsWithoutWindow | Self::Blobs(_) | Self::Venus(_)
        )
    }

    pub fn venus(self) -> bool {
        matches!(self, Self::Venus(_))
    }

    pub fn changed(self, change: Change) -> Self {
        let size = HostMemory(self.hostmem().unwrap_or(DEFAULT_SIZE));
        match change {
            Change::OpenGl if self.enabled() => Self::Off,
            Change::OpenGl => Self::OpenGl,
            Change::Blobs if self.blobs() => Self::OpenGl,
            Change::Blobs => Self::Blobs(size),
            Change::Venus if self.venus() => Self::Blobs(size),
            Change::Venus => Self::Venus(size),
            Change::Resize(delta) => {
                if self.hostmem().is_none() || delta == 0 {
                    return self;
                }
                let index = SIZES
                    .iter()
                    .position(|&s| s == size.0)
                    .map_or(if delta > 0 { -1 } else { 0 }, |i| i as i64);
                let next = HostMemory(
                    SIZES[(index + i64::from(delta)).rem_euclid(SIZES.len() as i64) as usize],
                );
                if self.venus() {
                    Self::Venus(next)
                } else if self.blobs() {
                    Self::Blobs(next)
                } else {
                    Self::OpenGlWithWindow(next)
                }
            }
        }
    }

    pub fn device(self) -> String {
        let mut device = String::from(if self.enabled() {
            "virtio-vga-gl"
        } else {
            "virtio-vga"
        });
        if let Some(size) = self.hostmem() {
            device.push_str(&format!(",hostmem={size}"));
        }
        if self.blobs() {
            device.push_str(",blob=on");
            if self.venus() {
                device.push_str(",venus=on");
            }
        }
        device
    }

    // Keep script editing strict. During profile import we also retain the
    // original device, so unrelated QEMU fields can be carried through safely.
    pub(crate) fn profile_mode(device: &str) -> Option<Self> {
        let (model, _) = device.split_once(',').unwrap_or((device, ""));
        if !matches!(
            model,
            "virtio-vga-gl" | "virtio-gpu-gl" | "virtio-gpu-gl-pci" | "virtio-gpu-gl-device"
        ) {
            return None;
        }
        let mut managed = String::from("virtio-vga-gl");
        for option in device.split(',').skip(1).filter(|s| managed_option(s)) {
            managed.push(',');
            managed.push_str(option);
        }
        Self::parse_device(&managed)
    }

    pub(crate) fn profile_device(self, original: Option<&str>) -> String {
        let Some((device, mode)) =
            original.and_then(|s| Self::profile_mode(s).map(|mode| (s, mode)))
        else {
            return self.device();
        };
        if mode == self {
            return device.to_owned();
        }
        // Only replace the managed options after an explicit mode/size change.
        let mut fields = device.split(',');
        let model = fields.next().unwrap();
        // Keep a separate PCI GPU attached when disabling its GL renderer.
        let mut updated = if self.enabled() {
            model.to_owned()
        } else {
            model.replacen("-gl", "", 1)
        };
        for option in fields
            .filter(|s| !managed_option(s))
            .filter(|s| {
                self.enabled() || !(s.starts_with("stats=") || s.starts_with("drm_native_context="))
            })
            .chain(self.device().split(',').skip(1))
        {
            updated.push(',');
            updated.push_str(option);
        }
        updated
    }

    /// Accept only settings we can round-trip without discarding custom options.
    pub fn parse_device(device: &str) -> Option<Self> {
        let mut fields = device.split(',');
        if fields.next()? != "virtio-vga-gl" {
            return None;
        }
        let (mut size, mut blob, mut venus) = (None, None, None);
        for field in fields {
            match field.split_once('=')? {
                ("hostmem", value) if size.is_none() => size = Some(HostMemory::bytes(value)?),
                ("blob", value) if blob.is_none() => blob = Some(parse_switch(value)?),
                ("venus", value) if venus.is_none() => venus = Some(parse_switch(value)?),
                _ => return None,
            }
        }
        // QEMU's explicit zero disables the window, just like omitting it.
        let size = match size {
            None | Some(0) => None,
            Some(bytes) => Some(HostMemory::from_bytes(bytes)?),
        };
        match (size, blob.unwrap_or(false), venus.unwrap_or(false)) {
            (None, false, false) => Some(Self::OpenGl),
            (Some(s), false, false) => Some(Self::OpenGlWithWindow(s)),
            (None, true, false) => Some(Self::BlobsWithoutWindow),
            (Some(s), true, false) => Some(Self::Blobs(s)),
            (Some(s), true, true) => Some(Self::Venus(s)),
            _ => None,
        }
    }
}

// Match complete words on simple argument lines. In particular, never treat
// part of a quoted shell string as a standalone QEMU flag.
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:[^\s'"\\]+|'[^']*'|"(?:[^"\\]|\\.)*"|\\.)+"#).unwrap());

const DEVICE_VAR: &str = "VM_CURATOR_VIDEO_DEVICE=";
const ARRAY: &str = "VM_CURATOR_VIDEO_ARGS=(";
const WINDOW_OVERRIDE: &str =
    "${VM_CURATOR_VIDEO_DEVICE},xres=${VM_CURATOR_WIDTH},yres=${VM_CURATOR_HEIGHT}";

struct Argument<'a> {
    range: std::ops::Range<usize>,
    flag: &'a str,
    value: &'a str,
}

fn literal(word: &str) -> &str {
    for quote in ['\'', '"'] {
        if let Some(inner) = word.strip_prefix(quote).and_then(|s| s.strip_suffix(quote)) {
            return inner;
        }
    }
    word
}

// Only edit self-contained shell words. A multiline string or heredoc can
// contain complete QEMU commands that are data, not arguments to modify.
fn validate_line(line: &str) -> Result<()> {
    if !line.contains(['\'', '"', '\\', '[']) && !line.contains("<<") {
        return Ok(());
    }
    let mut end = 0;
    for word in WORD.find_iter(line) {
        ensure!(
            !line[end..word.start()].contains(['\'', '"']),
            "Multiline quotes, edit launch.sh manually"
        );
        if word.as_str().starts_with('#') {
            return Ok(());
        }
        // The editor understands complete quoted flags, but not shell
        // concatenation or backslash escapes inside a flag.
        let word_text = word.as_str();
        let token = literal(
            word_text
                .split_once("=(")
                .map_or(word_text, |(_, first)| first),
        );
        if token.contains(['\'', '"', '\\']) {
            let unescaped = token.replace(['\'', '"', '\\'], "");
            ensure!(
                !matches!(
                    graphics_flag(&unescaped),
                    "-device" | "-display" | "-vga" | "-audiodev"
                ),
                "Compound graphics flag, edit launch.sh manually"
            );
        }
        // Indexed assignment can replace the adapter after the default
        // array has been parsed, including via a declaration or +=.
        ensure!(
            !matches!(
                token.split_once('['),
                Some((
                    "VM_CURATOR_VIDEO_ARGS"
                        | "VM_CURATOR_VIDEO_DEVICE"
                        | "SHARED_FOLDERS_ARGS"
                        | "SMBIOS_OPTS"
                        | "USB_PASSTHROUGH_ARGS"
                        | "PCI_PASSTHROUGH_ARGS"
                        | "DISK_PASSTHROUGH_ARGS",
                    _
                ))
            ),
            "Indexed graphics arguments, edit launch.sh manually"
        );
        ensure!(
            !word.as_str().contains("<<"),
            "Shell redirection with <<, edit launch.sh manually"
        );
        end = word.end();
    }
    ensure!(
        !line[end..].contains(['\'', '"']),
        "Multiline quotes, edit launch.sh manually"
    );
    Ok(())
}

fn video_device(value: &str) -> bool {
    is_vga_device(value)
        || matches!(
            value.split(',').next(),
            Some(
                "qxl"
                    | "virtio-gpu"
                    | "virtio-gpu-pci"
                    | "virtio-gpu-device"
                    | "virtio-gpu-gl"
                    | "virtio-gpu-gl-pci"
                    | "virtio-gpu-gl-device"
                    | "bochs-display"
                    | "ramfb"
            )
        )
}

fn fixed_non_video_device(value: &str) -> bool {
    let name = value.split(',').next().unwrap_or_default();
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        && !video_device(value)
}

// Profiles may store a flag and its value together, or in consecutive entries.
// Remove only the selected pairs, preserving unrelated arguments verbatim.
pub(crate) fn filter_video_args(
    args: &[String],
    mut take: impl FnMut(&str, &str) -> bool,
) -> Vec<String> {
    let mut remaining = Vec::new();
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let mut words = WORD.find_iter(arg);
        let mut kept = String::new();
        let mut start = 0;
        while let Some(word) = words.next() {
            let flag = graphics_flag(word.as_str());
            if !matches!(flag, "-device" | "-display" | "-vga") {
                continue;
            }
            let token = words.next();
            let value = match token {
                Some(value) => literal(value.as_str()),
                None => match iter.peek() {
                    Some(next) => literal(next.trim()),
                    None => break,
                },
            };
            if (flag != "-device" || video_device(value)) && take(flag, value) {
                kept.push_str(&arg[start..word.start()]);
                start = match token {
                    Some(value) => value.end(),
                    None => {
                        iter.next();
                        arg.len()
                    }
                };
            }
        }
        if start == 0 {
            remaining.push(arg.clone());
        } else {
            kept.push_str(&arg[start..]);
            if !kept.trim().is_empty() {
                remaining.push(kept.trim().to_owned());
            }
        }
    }
    remaining
}

pub(crate) fn is_vga_device(value: &str) -> bool {
    matches!(
        value.split(',').next(),
        Some(
            "virtio-vga-gl"
                | "virtio-vga"
                | "VGA"
                | "qxl-vga"
                | "vmware-svga"
                | "cirrus-vga"
                | "ati-vga"
        )
    )
}

pub(crate) fn has_vga_device(args: &[String]) -> bool {
    let mut words = args
        .iter()
        .flat_map(|arg| WORD.find_iter(arg))
        .map(|word| literal(word.as_str()));
    while let Some(flag) = words.next() {
        if graphics_flag(flag) == "-device" && words.next().is_some_and(is_vga_device) {
            return true;
        }
    }
    false
}

pub(crate) fn display_with_gl(display: &str, enabled: bool) -> String {
    let mut parts = display.split(',');
    let mut result = parts.next().unwrap_or_default().to_owned();
    if enabled {
        result.push(',');
        result.push_str(display_gl_mode(display).ok().flatten().unwrap_or("gl=on"));
    }
    for option in parts.filter(|s| !s.starts_with("gl=")) {
        result.push(',');
        result.push_str(option);
    }
    result
}

// QEMU accepts both spellings. Canonicalize before deciding which flags are
// related, including in profiles and potentially unresolved shell arrays.
fn graphics_flag(word: &str) -> &str {
    match literal(word) {
        "--device" => "-device",
        "--vga" => "-vga",
        "--display" => "-display",
        "--audiodev" => "-audiodev",
        other => other,
    }
}

// vm-curator stores these groups as one quoted string. Accept only the
// literal, non-video flags used by the passthrough generators.
fn managed_passthrough(line: &str) -> bool {
    let Some((name, value)) = line.split_once("=\"") else {
        return false;
    };
    if !matches!(
        name,
        "USB_PASSTHROUGH_ARGS" | "DISK_PASSTHROUGH_ARGS" | "PCI_PASSTHROUGH_ARGS"
    ) {
        return false;
    }
    let Some(value) = value.strip_suffix('"') else {
        return false;
    };
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " -_.,=:/+".contains(c))
    {
        return false;
    }
    let mut words = value.split_whitespace();
    while let Some(flag) = words.next() {
        match (name, flag) {
            ("USB_PASSTHROUGH_ARGS", "-usb") => continue,
            ("DISK_PASSTHROUGH_ARGS", "-drive")
                if words.next().is_some_and(|v| v.starts_with("file=")) =>
            {
                continue
            }
            ("DISK_PASSTHROUGH_ARGS", "-boot") if words.next() == Some("menu=on") => continue,
            (_, "-device") => {
                let model = words.next().and_then(|v| v.split(',').next());
                if !matches!(
                    (name, model),
                    ("USB_PASSTHROUGH_ARGS", Some("qemu-xhci" | "usb-host"))
                        | ("DISK_PASSTHROUGH_ARGS", Some("virtio-blk-pci"))
                        | ("PCI_PASSTHROUGH_ARGS", Some("vfio-pci"))
                ) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

fn qemu_executable(value: &str) -> bool {
    let name = value.rsplit('/').next().unwrap_or_default();
    (name.starts_with("qemu-system-") || matches!(name, "qemu-kvm" | "qemu"))
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/-_.".contains(c))
}

// A scalar in a quoted option value cannot add a QEMU argument. A free
// expansion, even a quoted array, could supply a hidden -device or -display.
fn known_argument(word: &str, previous: &str, groups: &[&str]) -> bool {
    if !word.contains('$') {
        return true;
    }
    match word {
        r#""${VM_CURATOR_VIDEO_ARGS[@]}""# => true,
        r#""${SMBIOS_OPTS[@]}""# => groups.contains(&"SMBIOS_OPTS"),
        r#""${SHARED_FOLDERS_ARGS[@]}""# => groups.contains(&"SHARED_FOLDERS_ARGS"),
        "$USB_PASSTHROUGH_ARGS" | "$DISK_PASSTHROUGH_ARGS" | "$PCI_PASSTHROUGH_ARGS" => {
            groups.contains(&&word[1..])
        }
        _ => {
            static SCALAR: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r#"^[^$"'\\]*"\$[a-zA-Z0-9_]+[^$"\\]*"[^$"'\\]*$"#).unwrap()
            });
            matches!(
                previous,
                "-drive" | "-name" | "-bios" | "-fda" | "-qmp" | "-chardev" | "-cdrom"
            ) && SCALAR.is_match(word)
        }
    }
}

// Preserve byte offsets while treating a continued command as one input.
// WORD skips the backslash-newline between tokens. A continuation inside
// a word could hide part of an option, so leave those scripts untouched.
fn logical_lines(script: &str) -> Result<Vec<(usize, &str)>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for raw in script.split_inclusive('\n') {
        end += raw.len();
        validate_line(raw.trim_end())?;
        if raw.ends_with("\\\n")
            && !raw.ends_with("\\\\\n")
            && !(raw.contains('#') && WORD.find_iter(raw).any(|w| w.as_str().starts_with('#')))
        {
            ensure!(
                raw[..raw.len() - 2].ends_with(char::is_whitespace)
                    || script[end..].starts_with(char::is_whitespace),
                "Continuation inside a shell word, edit launch.sh manually"
            );
            continue;
        }
        lines.push((start, &script[start..end]));
        start = end;
    }
    ensure!(start == end, "Incomplete shell command");
    Ok(lines)
}

// A generated launcher repeats the same graphics settings in each boot
// branch. Never borrow a display or adapter from a different command.
fn validate_commands(lines: &[(usize, &str)], mut args: &[Argument<'_>]) -> Result<()> {
    let mut managed = false;
    let mut groups = Vec::new();
    let mut group = None;
    let mut known_qemu = false;
    let mut signature = None;
    for &(start, raw) in lines {
        let end = start + raw.len();
        let command = raw.trim();
        let (local, rest) = args.split_at(args.partition_point(|a| a.range.start < end));
        args = rest;
        if let Some(name) = group {
            if command == ")" {
                groups.push(name);
                group = None;
            } else {
                ensure!(
                    !command.contains(['$', '`']) || command.starts_with('\''),
                    "Unresolved {name} argument"
                );
            }
        }
        if command.starts_with(ARRAY) || command.starts_with(DEVICE_VAR) {
            ensure!(
                signature.is_none(),
                "Video configuration after QEMU command"
            );
            managed = true;
            continue;
        }
        if let Some((name, value)) = command.split_once('=') {
            if name == "QEMU" {
                known_qemu = qemu_executable(literal(value));
            }
            if matches!(name, "VM_CURATOR_VIDEO_ARGS" | "VM_CURATOR_VIDEO_ARGS+") {
                anyhow::bail!("Unresolved video array, edit launch.sh manually");
            }
            if matches!(name, "SMBIOS_OPTS" | "SHARED_FOLDERS_ARGS") && value == "(" {
                group = Some(name);
            } else if managed_passthrough(command) {
                groups.push(name);
            }
        }
        let mut words = WORD
            .find_iter(command)
            .take_while(|w| !w.as_str().starts_with('#'))
            .map(|w| w.as_str());
        let Some(first) = words.next() else { continue };
        let executable = if first == "exec" {
            words.next().unwrap_or_default()
        } else {
            first
        };
        let qemu = qemu_executable(literal(executable))
            || (known_qemu
                && matches!(
                    executable,
                    "$QEMU" | r#""$QEMU""# | "${QEMU}" | r#""${QEMU}""#
                ));
        if !qemu && local.is_empty() {
            continue;
        }
        // The library also supports bare QEMU argument fragments.
        ensure!(
            qemu || (literal(first).starts_with('-')
                && !first.contains(['$', ';', '|', '&', '`'])
                && !managed
                && signature.is_none()),
            "Graphics flags outside QEMU, edit launch.sh manually"
        );
        let mut uses_array = false;
        let mut previous = executable;
        for word in words {
            ensure!(
                !word.contains([';', '|', '&', '`']) && !word.contains("$("),
                "Compound graphics command, edit launch.sh manually"
            );
            ensure!(
                known_argument(word, previous, &groups),
                "Unresolved QEMU arguments, edit launch.sh manually"
            );
            uses_array |= literal(word) == "${VM_CURATOR_VIDEO_ARGS[@]}";
            previous = literal(word);
        }
        ensure!(
            managed == uses_array,
            "Unresolved video array, edit launch.sh manually"
        );
        let settings: Vec<_> = local.iter().map(|a| (a.flag, a.value)).collect();
        let current = (qemu, uses_array, settings);
        ensure!(
            signature
                .as_ref()
                .is_none_or(|previous| previous == &current),
            "Different graphics settings across commands, edit launch.sh manually"
        );
        signature = Some(current);
    }
    ensure!(args.is_empty(), "Unresolved video command");
    Ok(())
}

fn arguments(script: &str) -> Result<Vec<Argument<'_>>> {
    let mut args: Vec<Argument> = Vec::new();
    let commands = logical_lines(script)?;
    let mut lines = commands.iter().copied().peekable();
    while let Some((start, raw)) = lines.next() {
        let line = raw.trim_end();
        if line.trim_start().starts_with('#') {
            continue;
        }
        // Managed passthrough arrays put -device and its value on separate
        // lines. Only skip the pair when the device is known to be unrelated.
        if graphics_flag(line.trim_start()) == "-device" {
            ensure!(
                lines
                    .peek()
                    .is_some_and(|(_, next)| fixed_non_video_device(literal(next.trim()))),
                "Unresolved device in shell array, edit launch.sh manually"
            );
            continue;
        }
        if managed_passthrough(line.trim_start()) {
            continue;
        }
        if let Some(value) = line.strip_prefix(DEVICE_VAR) {
            let value = literal(value);
            ensure!(
                matches!(value, "" | "VGA" | "qxl-vga" | "virtio-vga")
                    || ((Graphics::profile_mode(value).is_some()
                        || matches!(
                            value.split(',').next(),
                            Some("virtio-gpu-pci" | "virtio-gpu" | "virtio-gpu-device")
                        ))
                        && value
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "-_.,=".contains(c))),
                "Custom window video device"
            );
            args.push(Argument {
                range: start + DEVICE_VAR.len()..start + line.len(),
                flag: DEVICE_VAR,
                value,
            });
            continue;
        }
        if !line.trim_start().starts_with(ARRAY)
            && !line.contains("-display")
            && !line.contains("-vga")
            && !line.contains("-device")
            && !line.contains("-audiodev")
        {
            continue;
        }
        let trimmed = line.trim_start();
        let managed = trimmed.starts_with(ARRAY);
        let (base, body) = if let Some(array) = trimmed.strip_prefix(ARRAY) {
            ensure!(
                !array.contains('['),
                "Indexed video array, edit launch.sh manually"
            );
            if array.contains(['$', '`']) {
                let options = if let Some(vga) = array.strip_prefix("-vga ") {
                    let (model, options) = vga.split_once(' ').unwrap_or_default();
                    ensure!(
                        matches!(
                            model,
                            "std" | "virtio" | "qxl" | "cirrus" | "vmware" | "none"
                        ),
                        "Custom VGA override"
                    );
                    options
                } else {
                    array
                };
                let override_device = options
                    .strip_prefix("-device \"")
                    .and_then(|s| s.strip_suffix("\")"));
                ensure!(
                    override_device == Some(WINDOW_OVERRIDE)
                        && args.iter().any(|a| a.flag == DEVICE_VAR),
                    "Unresolved video array, edit launch.sh manually"
                );
            }
            (
                start + line.len() - trimmed.len() + ARRAY.len(),
                array
                    .strip_suffix(')')
                    .ok_or_else(|| anyhow::anyhow!("Custom video array"))?,
            )
        } else {
            (start, line)
        };
        let mut words = WORD.find_iter(body);
        while let Some(word) = words.next() {
            let flag = graphics_flag(word.as_str());
            if word.as_str().starts_with('#') {
                break;
            }
            if let Some((_, first)) = flag.split_once("=(") {
                let first = graphics_flag(first);
                if first == "-device" {
                    let value = words
                        .next()
                        .map(|v| literal(v.as_str().trim_end_matches(')')));
                    ensure!(
                        value.is_some_and(fixed_non_video_device),
                        "Unmanaged device array, edit launch.sh manually"
                    );
                    continue;
                }
                ensure!(
                    !matches!(first, "-vga" | "-display"),
                    "Unmanaged graphics array, edit launch.sh manually"
                );
            }
            if !matches!(flag, "-vga" | "-device" | "-display" | "-audiodev") {
                ensure!(
                    !["-vga", "-device", "-display"].iter().any(|name| {
                        flag.split_once(name)
                            .is_some_and(|(_, tail)| tail.starts_with(char::is_whitespace))
                    }),
                    "Embedded graphics arguments, edit launch.sh manually"
                );
                continue;
            }
            let token = words
                .next()
                .ok_or_else(|| anyhow::anyhow!("Missing {flag} argument"))?;
            let value = literal(token.as_str());
            if flag == "-audiodev" && value != "pa,id=audio0" && !value.starts_with("spice,") {
                continue;
            }
            if flag == "-device" && !video_device(value) {
                // The managed resolution override is rebuilt from DEVICE_VAR.
                let override_arg = value == WINDOW_OVERRIDE
                    && managed
                    && args.iter().any(|arg| arg.flag == DEVICE_VAR);
                ensure!(
                    override_arg || fixed_non_video_device(value),
                    "Unresolved device, edit launch.sh manually"
                );
                continue;
            }
            ensure!(
                !value.is_empty()
                    && value
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.,=".contains(c)),
                "Custom {flag} argument, edit launch.sh manually"
            );
            args.push(Argument {
                range: base + word.start()..base + token.end(),
                flag,
                value,
            });
        }
    }
    validate_commands(&commands, &args)?;
    Ok(args)
}

fn display_gl_mode(value: &str) -> Result<Option<&str>> {
    let mut fields = value.split(',').filter(|field| field.starts_with("gl="));
    let gl = fields.next();
    ensure!(fields.next().is_none(), "Conflicting display GL options");
    match gl {
        None | Some("gl=off" | "gl=false") => Ok(None),
        Some("gl=on" | "gl=true" | "gl=core" | "gl=es") => Ok(gl),
        _ => anyhow::bail!("Unsupported display GL option"),
    }
}

struct State {
    device: Option<Graphics>,
    display_gl: bool,
}

impl State {
    fn parse(args: &[Argument<'_>]) -> Result<Self> {
        let mut device = None;
        let mut display_gl = false;
        for arg in args {
            let found = match (arg.flag, arg.value) {
                (DEVICE_VAR, value) => {
                    // Display changes can preserve a custom GPU verbatim.
                    // A mode edit would also have to rebuild its override.
                    ensure!(
                        matches!(value, "" | "VGA" | "qxl-vga" | "virtio-vga")
                            || Graphics::parse_device(value).is_some(),
                        "Custom window video device"
                    );
                    continue;
                }
                ("-display", value) => {
                    display_gl |= display_gl_mode(value)?.is_some();
                    continue;
                }
                ("-vga", "std" | "virtio" | "qxl" | "cirrus" | "vmware")
                | ("-device", "virtio-vga" | "VGA" | "qxl-vga") => Graphics::Off,
                ("-device", value) => Graphics::parse_device(value).ok_or_else(|| {
                    anyhow::anyhow!("Custom video device, edit launch.sh manually")
                })?,
                ("-vga", _) => anyhow::bail!("Unsupported VGA setting"),
                _ => continue,
            };
            ensure!(device.is_none_or(|m| m == found), "Mixed video settings");
            device = Some(found);
        }
        Ok(Self { device, display_gl })
    }

    fn mode(&self) -> Graphics {
        match self.device {
            None | Some(Graphics::Off) if self.display_gl => Graphics::OpenGl,
            other => other.unwrap_or_default(),
        }
    }
}

pub fn inspect(script: &str) -> Result<Graphics> {
    Ok(State::parse(&arguments(script)?)?.mode())
}

pub fn current(script: &str) -> Graphics {
    inspect(script).unwrap_or_default()
}

pub(crate) fn supports_gl(backend: &str) -> bool {
    matches!(backend.split(',').next(), Some("gtk" | "sdl"))
}

/// Keep backend-specific options on their original display.
pub fn change_display(script: &str, backend: &str) -> Result<String> {
    let args = arguments(script)?;
    let accelerated = args.iter().any(|a| {
        matches!(a.flag, "-device" | DEVICE_VAR)
            && matches!(
                a.value.split(',').next(),
                Some(
                    "virtio-vga-gl"
                        | "virtio-gpu-gl"
                        | "virtio-gpu-gl-pci"
                        | "virtio-gpu-gl-device"
                )
            )
    }) || args
        .iter()
        .filter(|a| a.flag == "-display")
        .any(|a| !matches!(display_gl_mode(a.value), Ok(None)));
    ensure!(
        !accelerated || supports_gl(backend),
        "Disable OpenGL before switching away from GTK or SDL"
    );
    let mut updated = script.to_owned();
    let mut found = false;
    let was_spice = args
        .iter()
        .any(|a| a.flag == "-display" && a.value.split(',').next() == Some("spice-app"));
    for arg in args.iter().rev() {
        if arg.flag == "-audiodev" && was_spice != (backend == "spice-app") {
            // Keep the audio ID used by the guest codecs. QEMU requires an
            // active SPICE server for the spice audio driver.
            match (was_spice, arg.value) {
                (true, "spice,id=audio0") => {
                    updated.replace_range(arg.range.clone(), "-audiodev pa,id=audio0")
                }
                (false, "pa,id=audio0") => {
                    updated.replace_range(arg.range.clone(), "-audiodev spice,id=audio0")
                }
                (true, value) if value.starts_with("spice,") => {
                    anyhow::bail!("Custom SPICE audio, edit launch.sh manually")
                }
                _ => {}
            }
        }
        if arg.flag != "-display" {
            continue;
        }
        found = true;
        let mut fields = arg.value.split(',');
        if fields.next() == Some(backend) {
            continue;
        }
        ensure!(
            fields.all(|s| s.starts_with("gl=")),
            "Custom display options, edit launch.sh manually"
        );
        let mut display = format!("-display {backend}");
        if accelerated {
            display.push(',');
            display.push_str(display_gl_mode(arg.value)?.unwrap_or("gl=on"));
        }
        updated.replace_range(arg.range.clone(), &display);
    }
    ensure!(found, "No supported display found");
    Ok(updated)
}

pub fn edit(script: &str, change: Change) -> Result<(String, Graphics)> {
    edit_with_displays(script, change, None)
}

pub(crate) fn edit_with_displays(
    script: &str,
    change: Change,
    detected: Option<&[String]>,
) -> Result<(String, Graphics)> {
    let arguments = arguments(script)?;
    let state = State::parse(&arguments)?;
    let old = state.mode();
    let new = old.changed(change);
    // A display can have GL enabled independently of the guest adapter.
    // Turning it off must leave the original non-GL adapter untouched.
    let display_only =
        !new.enabled() && state.display_gl && !state.device.is_some_and(Graphics::enabled);
    ensure!(
        state.device.is_some() || display_only,
        "No supported video device"
    );
    let device = new.device();
    let video = if new.enabled() {
        format!("-device {device}")
    } else {
        "-vga virtio".into()
    };
    let mut output = script.to_owned();
    let mut displays = 0;
    for arg in arguments.into_iter().rev() {
        match arg.flag {
            _ if display_only && arg.flag != "-display" => continue,
            DEVICE_VAR => output.replace_range(arg.range, &device),
            "-display" => {
                displays += 1;
                let backend = arg.value.split(',').next().unwrap();
                ensure!(
                    !new.enabled()
                        || (supports_gl(backend)
                            && detected.is_none_or(|list| list.iter().any(|name| name == backend))),
                    "Choose GTK or SDL before enabling 3D"
                );
                let display = format!("-display {}", display_with_gl(arg.value, new.enabled()));
                output.replace_range(arg.range, &display);
            }
            "-device" | "-vga" => output.replace_range(arg.range, &video),
            _ => continue,
        }
    }
    ensure!(displays > 0 || !new.enabled(), "No supported display found");
    Ok((output, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_indexed_array_updates_and_compound_flags() {
        for script in [
            r#"VM_CURATOR_VIDEO_ARGS=(-vga std)
VM_CURATOR_VIDEO_ARGS[0]=-device
VM_CURATOR_VIDEO_ARGS[1]=virtio-vga-gl
qemu-system-x86_64 "${VM_CURATOR_VIDEO_ARGS[@]}" -display gtk,gl=on"#,
            r#"VM_CURATOR_VIDEO_ARGS=([0]=-device [1]=virtio-vga-gl)
qemu-system-x86_64 "${VM_CURATOR_VIDEO_ARGS[@]}" -display gtk,gl=on"#,
            r#"VM_CURATOR_VIDEO_ARGS=('-de'vice virtio-vga-gl)
qemu-system-x86_64 "${VM_CURATOR_VIDEO_ARGS[@]}" -display gtk,gl=on"#,
            r#"qemu-system-x86_64 '-de'vice virtio-vga-gl -display gtk,gl=on"#,
            r#"qemu-system-x86_64 -de\vice virtio-vga-gl -display gtk,gl=on"#,
            r#"qemu-system-x86_64 -de\
vice virtio-vga-gl -display gtk,gl=on"#,
            r#"qemu-system-x86_64 -device virtio-vga-gl --dis"play" gtk,gl=on"#,
        ] {
            assert!(edit(script, Change::OpenGl).is_err(), "{script}");
            assert!(change_display(script, "sdl").is_err(), "{script}");
        }
    }

    #[test]
    fn continued_flags_and_values_are_edited_as_a_pair() {
        let input = r#"qemu-system-x86_64 -device \
    virtio-vga-gl -display \
    gtk,gl=on"#;
        let (off, _) = edit(input, Change::OpenGl).unwrap();
        assert_eq!(off, "qemu-system-x86_64 -vga virtio -display gtk");
        assert_eq!(
            change_display(input, "sdl").unwrap(),
            "qemu-system-x86_64 -device \\\n    virtio-vga-gl -display sdl,gl=on"
        );
        let custom = input.replace("virtio-vga-gl", "virtio-vga-gl,id=gpu0");
        assert!(edit(&custom, Change::OpenGl).is_err());
        assert!(change_display(&custom, "none").is_err());
        assert!(edit(&input.replace("virtio-vga-gl", "$GPU"), Change::OpenGl).is_err());
    }

    #[test]
    fn generated_continued_nonvideo_device_survives_graphics_edits() {
        use crate::{
            metadata::QemuProfile, vm::create::generate_launch_script_with_os,
            wizard_types::WizardQemuConfig,
        };
        let cfg = WizardQemuConfig::from_profile(&QemuProfile {
            vga: "virtio".into(),
            display: "sdl".into(),
            usb_tablet: false,
            extra_args: vec!["-device".into(), "usb-tablet".into()],
            ..Default::default()
        });
        let script =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
        assert!(script.contains("-device \\\n        usb-tablet"));
        assert_eq!(inspect(&script).unwrap(), Graphics::Off);
        let (enabled, _) = edit(&script, Change::Venus).unwrap();
        assert!(inspect(&enabled).unwrap().venus());
        let switched = change_display(&enabled, "gtk").unwrap();
        let (disabled, _) = edit(&switched, Change::OpenGl).unwrap();
        assert_eq!(disabled, script.replace("-display sdl", "-display gtk"));
    }

    #[test]
    fn unresolved_argument_expansions_cannot_hide_a_gl_device() {
        for script in [
            r#"GPU='-device'
qemu-system-x86_64 $GPU virtio-vga-gl -display gtk,gl=on"#,
            r#"FLAG=-device
VIDEO=("$FLAG" virtio-vga-gl)
qemu-system-x86_64 "${VIDEO[@]}" -display gtk,gl=on"#,
            r#"FLAG=-device
VM_CURATOR_VIDEO_ARGS=("$FLAG" virtio-vga-gl)
qemu-system-x86_64 "${VM_CURATOR_VIDEO_ARGS[@]}" -display gtk,gl=on"#,
            r#"qemu-system-x86_64 "$@" -display gtk,gl=on"#,
            r#"qemu-system-x86_64 $USB_PASSTHROUGH_ARGS -display gtk,gl=on"#,
            r#"QEMU=echo
"$QEMU" -vga virtio -display gtk"#,
            r#"QEMU="$EXECUTABLE"
"$QEMU" -vga virtio -display gtk"#,
        ] {
            assert!(edit(script, Change::OpenGl).is_err(), "{script}");
            assert!(change_display(script, "sdl").is_err(), "{script}");
        }
    }

    #[test]
    fn literal_emulator_assignments_work_for_display_and_mode_edits() {
        for invocation in [r#""$QEMU""#, "$QEMU", r#"exec "${QEMU}""#] {
            let script = format!("QEMU=qemu-system-x86_64\n{invocation} -vga virtio -display gtk");
            let (enabled, _) = edit(&script, Change::Venus).unwrap();
            assert!(enabled.contains("venus=on"));
            let switched = change_display(&enabled, "sdl").unwrap();
            assert_eq!(
                edit(&switched, Change::OpenGl).unwrap().0,
                script.replace("gtk", "sdl")
            );
        }
    }

    #[test]
    fn display_edits_preserve_custom_generated_gl_devices_and_overrides() {
        use crate::{
            metadata::QemuProfile, vm::create::generate_launch_script_with_os,
            wizard_types::WizardQemuConfig,
        };
        for model in [
            "virtio-vga-gl,id=gpu0",
            "virtio-gpu-gl-pci",
            "virtio-gpu-gl-pci,id=gpu1",
        ] {
            let cfg = WizardQemuConfig::from_profile(&QemuProfile {
                vga: "none".into(),
                display: "gtk".into(),
                extra_args: vec![format!("-device {model}")],
                ..Default::default()
            });
            let script =
                generate_launch_script_with_os("Test", "disk.qcow2", None, false, &cfg, None, None);
            assert!(script.contains(model));
            let updated = change_display(&script, "sdl").unwrap();
            assert_eq!(
                updated,
                script.replace("-display gtk,gl=on", "-display sdl,gl=on")
            );
            assert!(updated.contains("-display sdl,gl=on"));
            assert!(change_display(&script, "none").is_err());
            assert!(edit(&script, Change::Venus).is_err());
        }
    }

    #[test]
    fn managed_passthrough_preserves_non_graphics_devices() {
        let passthrough = concat!(
            "USB_PASSTHROUGH_ARGS=\"-usb -device qemu-xhci,id=xhci,p2=8,p3=8 -device usb-host,bus=xhci.0,vendorid=0x1234,productid=0x5678\"\n",
            "DISK_PASSTHROUGH_ARGS=\"-drive file=/dev/sdb,format=raw,if=none,id=pdisk0,cache=none -device virtio-blk-pci,drive=pdisk0 -boot menu=on\"\n",
            "PCI_PASSTHROUGH_ARGS=\"-device vfio-pci,host=0000:01:00.0,multifunction=on -device vfio-pci,host=0000:01:00.1\"\n",
        );
        let script = format!("{passthrough}qemu-system-x86_64 -vga virtio -display gtk $USB_PASSTHROUGH_ARGS $DISK_PASSTHROUGH_ARGS $PCI_PASSTHROUGH_ARGS\n");
        let (enabled, _) = edit(&script, Change::Venus).unwrap();
        assert!(current(&enabled).venus());
        let switched = change_display(&enabled, "sdl").unwrap();
        assert_eq!(
            edit(&switched, Change::OpenGl).unwrap().0,
            script.replace("gtk", "sdl")
        );

        for unsafe_device in ["virtio-vga-gl", "$VIDEO", "usb-host -display gtk"] {
            let custom = script.replace("qemu-xhci", unsafe_device);
            assert!(edit(&custom, Change::Venus).is_err());
            assert!(change_display(&custom, "sdl").is_err());
        }
    }

    #[test]
    fn double_dash_flags_are_edited_together() {
        for (device, display) in [
            ("--device", "-display"),
            ("-device", "--display"),
            ("--device", "--display"),
        ] {
            let script = format!(
                "exec /usr/bin/qemu-system-x86_64 {device} virtio-vga-gl {display} sdl,gl=on"
            );
            assert!(change_display(&script, "none").is_err());
            assert_eq!(
                edit(&script, Change::OpenGl).unwrap().0,
                "exec /usr/bin/qemu-system-x86_64 -vga virtio -display sdl"
            );
        }
        let (enabled, _) =
            edit("qemu-system-x86_64 --vga std --display sdl", Change::Venus).unwrap();
        assert_eq!(enabled, "qemu-system-x86_64 -device virtio-vga-gl,hostmem=8G,blob=on,venus=on -display sdl,gl=on");
    }

    #[test]
    fn never_combine_graphics_arguments_across_commands() {
        for script in [
            "echo -vga std\nqemu-system-x86_64 -display gtk",
            "qemu-system-x86_64 -vga std -display gtk\necho -display gtk",
            "qemu-system-x86_64 -vga std -display gtk\nqemu-system-x86_64 -vga std",
            "qemu-system-x86_64 -vga std\nqemu-system-x86_64 -display gtk",
            "qemu-system-x86_64 -vga std && echo -display gtk",
            "qemu-system-x86_64 -vga std # comment \\\necho -display gtk",
            "qemu-system-x86_64 -vga std -display gtk\nqemu-system-x86_64 -vga virtio -display gtk",
            "VM_CURATOR_VIDEO_ARGS=(-vga std)\nqemu-system-x86_64 -display gtk",
        ] {
            assert!(edit(script, Change::Venus).is_err(), "{script}");
            assert!(change_display(script, "sdl").is_err(), "{script}");
        }
        let branch = "qemu-system-x86_64 \\\n    -vga std \\\n    -display gtk\n";
        let (updated, _) = edit(&branch.repeat(2), Change::Venus).unwrap();
        assert_eq!(updated.matches("venus=on").count(), 2);
        assert_eq!(updated.matches("-display gtk,gl=on").count(), 2);
    }

    #[test]
    fn leaves_custom_video_and_incompatible_displays_alone() {
        for script in [
            "-device virtio-vga-gl,id=gpu0 -display gtk",
            "-vga std -display none",
            "-device usb-tablet -device virtio-vga-gl,id=gpu0 -display sdl",
            "-vga std\n-device virtio-vga-gl\n-display sdl",
            "# -vga std\n-display gtk",
        ] {
            assert!(edit(script, Change::Venus).is_err());
        }
    }

    #[test]
    fn shared_folder_array_is_preserved_during_graphics_and_display_edits() {
        let shared = "SHARED_FOLDERS_ARGS=(\n    -device\n    'virtio-9p-pci,fsdev=fsdev0,mount_tag=share'\n)\n";
        let script = format!("{shared}VM_CURATOR_VIDEO_DEVICE=virtio-vga-gl\nVM_CURATOR_VIDEO_ARGS=(-device virtio-vga-gl)\nqemu-system-x86_64 \"${{VM_CURATOR_VIDEO_ARGS[@]}}\" -display sdl,gl=on\n");
        let (updated, mode) = edit(&script, Change::Venus).unwrap();
        assert!(mode.venus());
        assert_eq!(current(&updated), mode);
        assert_eq!(updated.replace(",hostmem=8G,blob=on,venus=on", ""), script);
        assert_eq!(
            change_display(&updated, "gtk").unwrap(),
            updated.replace("sdl", "gtk")
        );
    }

    #[test]
    fn existing_vm_keeps_gtk_and_rejects_unavailable_displays() {
        let gtk_only = ["gtk".to_owned()];
        let script = "-vga virtio -display gtk";
        let (enabled, _) = edit_with_displays(script, Change::Venus, Some(&gtk_only)).unwrap();
        assert!(enabled.ends_with("-display gtk,gl=on"));
        assert!(edit_with_displays(script, Change::Venus, Some(&["none".into()])).is_err());
        assert!(edit_with_displays(&enabled, Change::OpenGl, Some(&["none".into()])).is_ok());
    }

    #[test]
    fn quoted_flags_are_edited_together() {
        let script = "qemu-system-x86_64 \"-device\" virtio-vga-gl '-display' sdl,gl=on";
        let (updated, mode) = edit(script, Change::OpenGl).unwrap();
        assert_eq!(mode, Graphics::Off);
        assert_eq!(updated, "qemu-system-x86_64 -vga virtio -display sdl");
        assert_eq!(
            change_display(script, "gtk").unwrap(),
            "qemu-system-x86_64 \"-device\" virtio-vga-gl -display gtk,gl=on"
        );
        let (enabled, _) = edit("'-vga' std '-display' gtk", Change::Venus).unwrap();
        assert!(enabled.contains("venus=on -display gtk,gl=on"));
    }

    #[test]
    fn explicit_gl_modes_survive_graphics_and_backend_changes() {
        for gl in ["core", "es", "true"] {
            let script =
                format!("-device virtio-vga-gl,hostmem=8G,blob=on,venus=on -display gtk,gl={gl}");
            let (smaller, _) = edit(&script, Change::Resize(-1)).unwrap();
            assert_eq!(smaller, script.replace("8G", "4G"));
            let switched = change_display(&smaller, "sdl").unwrap();
            assert_eq!(switched, smaller.replace("gtk", "sdl"));
            let (blobs, _) = edit(&switched, Change::Venus).unwrap();
            assert_eq!(blobs, switched.replace(",venus=on", ""));
            assert_eq!(
                edit(&blobs, Change::OpenGl).unwrap().0,
                "-vga virtio -display sdl"
            );
        }
    }

    #[test]
    fn display_only_gl_preserves_original_adapter_when_disabled() {
        for vga in ["std", "qxl", "virtio"] {
            let base = format!("-vga {vga} -display gtk");
            let script = format!("{base},gl=on");
            assert_eq!(current(&script), Graphics::OpenGl);
            assert_eq!(
                edit(&script, Change::OpenGl).unwrap(),
                (base, Graphics::Off)
            );
        }
    }

    #[test]
    fn gtk_specific_options_stay_on_gtk() {
        let script =
            "qemu-system-x86_64 -vga std -display 'gtk,grab-on-hover=on' # -display none\n";
        let (updated, _) = edit(script, Change::Venus).unwrap();
        assert!(updated.ends_with("-display gtk,gl=on,grab-on-hover=on # -display none\n"));
        assert!(change_display(&updated, "sdl").is_err());
        let (off, _) = edit(&updated, Change::OpenGl).unwrap();
        assert!(off.ends_with("-display gtk,grab-on-hover=on # -display none\n"));
    }

    #[test]
    fn quoted_values_and_inline_comments_are_handled_as_whole_words() {
        let script =
            "qemu-system-x86_64 -device 'virtio-vga-gl' -display \"sdl,gl=on\" # -vga std\n";
        let (updated, mode) = edit(script, Change::Venus).unwrap();
        assert_eq!(current(&updated), mode);
        assert!(updated.ends_with("-display sdl,gl=on # -vga std\n"));
        assert!(change_display(&updated, "gtk")
            .unwrap()
            .ends_with("-display gtk,gl=on # -vga std\n"));
    }

    #[test]
    fn preserves_display_options_and_comments() {
        let script = "# -vga qxl\n-vga std -display gtk,show-cursor=on,gl=off\n";
        let (updated, _) = edit(script, Change::Blobs).unwrap();
        assert_eq!(updated, "# -vga qxl\n-device virtio-vga-gl,hostmem=8G,blob=on -display gtk,gl=on,show-cursor=on\n");
    }
}
