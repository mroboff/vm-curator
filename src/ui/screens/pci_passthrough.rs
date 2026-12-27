//! PCI Passthrough Screen
//!
//! Displays PCI devices for passthrough selection with special handling for GPUs.
//! Shows IOMMU groups, driver bindings, and prerequisite status.

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    prelude::*,
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::app::{App, ConfirmAction, Screen, UnsavedKind};
use crate::hardware::PciDevice;

/// Render the PCI passthrough screen
pub fn render(app: &App, frame: &mut Frame) {
    let area = frame.area();

    // Calculate dialog size - larger to accommodate device list
    let dialog_width = 85.min(area.width.saturating_sub(4));
    let dialog_height = 28.min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);

    // Clear the background
    frame.render_widget(Clear, dialog_area);

    let selected_count = app.selected_pci_devices.len();
    let title = if app.config.single_gpu_enabled {
        // Single GPU mode - don't show GPU count (boot VGA is passed through differently)
        format!(" PCI Passthrough ({} selected) ", selected_count)
    } else if app.config.enable_multi_gpu_passthrough {
        let gpu_count = app
            .pci_devices
            .iter()
            .filter(|d| d.is_gpu() && !d.is_boot_vga)
            .count();
        format!(
            " PCI Passthrough ({} selected, {} GPU{} available) ",
            selected_count,
            gpu_count,
            if gpu_count == 1 { "" } else { "s" }
        )
    } else {
        format!(" PCI Passthrough ({} selected) ", selected_count)
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    // Layout: status bar, device list, help
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3), // Status bar
            Constraint::Min(8),    // Device list
            Constraint::Length(2), // Help text
        ])
        .split(inner);

    // Render status bar
    render_status_bar(app, frame, chunks[0]);

    // Add horizontal margins for device list
    let h_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(1), // Left margin
            Constraint::Min(1),    // Content
            Constraint::Length(1), // Right margin
        ])
        .split(chunks[1]);

    // Render device list
    render_device_list(app, frame, h_chunks[1]);

    // Help text - show GPU options only when multi-GPU passthrough is enabled (not single GPU)
    let help_text = if app.config.enable_multi_gpu_passthrough && !app.config.single_gpu_enabled {
        "[Space] Toggle  [g] Auto-select GPU  [a] Add IOMMU siblings  [Enter/s] Save  [p] Prereqs  [Esc] Back"
    } else {
        "[Space] Toggle  [a] Add IOMMU siblings  [Enter/s] Save  [Esc] Back"
    };
    let help = Paragraph::new(help_text)
        .style(Style::default().fg(Color::DarkGray))
        .alignment(Alignment::Center);
    frame.render_widget(help, chunks[2]);
}

/// Render the status bar showing prerequisite status
fn render_status_bar(app: &App, frame: &mut Frame, area: Rect) {
    // Handle different GPU passthrough modes
    let spans = if app.config.single_gpu_enabled {
        // Single GPU passthrough mode
        vec![
            Span::styled(" Mode: ", Style::default().fg(Color::White)),
            Span::styled("Single GPU Passthrough", Style::default().fg(Color::Cyan)),
            Span::styled(
                "  (GPU selection managed via Single GPU Setup)",
                Style::default().fg(Color::DarkGray),
            ),
        ]
    } else if app.config.enable_multi_gpu_passthrough {
        // Multi-GPU passthrough mode - show full status
        let status = app.multi_gpu_status.as_ref();
        let (status_text, status_color) = if let Some(status) = status {
            if status.is_ready() {
                (status.summary(), Color::Green)
            } else {
                (status.summary(), Color::Yellow)
            }
        } else {
            ("Status unknown".to_string(), Color::DarkGray)
        };

        let mut spans = vec![
            Span::styled(" Status: ", Style::default().fg(Color::White)),
            Span::styled(status_text, Style::default().fg(status_color)),
        ];

        // Add quick indicators
        if let Some(status) = status {
            spans.push(Span::raw("  |  "));
            spans.push(Span::styled(
                "IOMMU",
                Style::default().fg(if status.iommu_enabled {
                    Color::Green
                } else {
                    Color::Red
                }),
            ));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                "VFIO",
                Style::default().fg(if status.vfio_loaded {
                    Color::Green
                } else {
                    Color::Red
                }),
            ));
        }
        spans
    } else {
        // GPU passthrough disabled - show simple message
        vec![Span::styled(
            " Select PCI devices to pass through to the VM",
            Style::default().fg(Color::DarkGray),
        )]
    };

    let status_para = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(Color::DarkGray)),
    );

    frame.render_widget(status_para, area);
}

/// Render the device list
fn render_device_list(app: &App, frame: &mut Frame, area: Rect) {
    if app.pci_devices.is_empty() {
        let msg = Paragraph::new(
            "No PCI devices found.\n\nEnsure you have permission to read /sys/bus/pci/devices.",
        )
        .style(Style::default().fg(Color::DarkGray))
        .alignment(Alignment::Center);
        frame.render_widget(msg, area);
        return;
    }

    // Filter devices to show useful passthrough candidates
    let gpu_enabled = app.config.enable_multi_gpu_passthrough;
    let relevant_devices: Vec<(usize, &PciDevice)> = app
        .pci_devices
        .iter()
        .enumerate()
        .filter(|(_, d)| is_relevant_pci_device(d, gpu_enabled, &app.pci_devices))
        .collect();

    let items: Vec<ListItem> = relevant_devices
        .iter()
        .map(|(original_idx, device)| {
            let selected = app.selected_pci_devices.contains(original_idx);
            let is_current = *original_idx == app.selected_menu_item;

            // Build the display line
            let checkbox = if selected { "[X]" } else { "[ ]" };

            // Determine device color based on type
            let device_color = if device.is_boot_vga {
                Color::Red // Boot VGA - cannot select
            } else if device.is_gpu() {
                Color::Cyan // GPU - highlight
            } else if device.is_audio() {
                Color::Magenta // Audio device
            } else {
                Color::White
            };

            // Build device info string
            let mut info_parts = vec![device.short_vendor().to_string()];

            if !device.device_name.is_empty() {
                info_parts.push(device.device_name.clone());
            } else {
                info_parts.push(device.class_description().to_string());
            }

            let device_info = info_parts.join(" ");

            // Driver binding
            let driver_info = device
                .driver
                .as_ref()
                .map(|d| format!("[{}]", d))
                .unwrap_or_else(|| "[no driver]".to_string());

            let driver_color = if device.is_vfio_bound() {
                Color::Green
            } else {
                Color::DarkGray
            };

            // IOMMU group
            let iommu_info = device
                .iommu_group
                .map(|g| format!("IOMMU:{}", g))
                .unwrap_or_else(|| "no IOMMU".to_string());

            // Build the line with proper formatting
            let line = Line::from(vec![
                Span::styled(
                    format!("{} ", checkbox),
                    if is_current {
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD)
                    } else if selected {
                        Style::default().fg(Color::Green)
                    } else {
                        Style::default().fg(Color::White)
                    },
                ),
                Span::styled(
                    format!("{:<12} ", device.address),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    format!("{:<40} ", truncate_str(&device_info, 40)),
                    Style::default().fg(device_color),
                ),
                Span::styled(
                    format!("{:<12} ", driver_info),
                    Style::default().fg(driver_color),
                ),
                Span::styled(iommu_info, Style::default().fg(Color::DarkGray)),
            ]);

            // Add boot VGA warning
            let mut lines = vec![line];
            if device.is_boot_vga {
                lines.push(Line::styled(
                    "     (Boot VGA - cannot be passed through)",
                    Style::default()
                        .fg(Color::Red)
                        .add_modifier(Modifier::ITALIC),
                ));
            }

            ListItem::new(lines)
        })
        .collect();

    // Map selected_menu_item to the filtered list index
    let list_selected = relevant_devices
        .iter()
        .position(|(idx, _)| *idx == app.selected_menu_item);

    let mut state = ListState::default();
    state.select(list_selected);

    let list = List::new(items)
        .highlight_symbol("> ")
        .highlight_style(Style::default().add_modifier(Modifier::BOLD));

    frame.render_stateful_widget(list, area, &mut state);
}

/// Render the prerequisites screen
#[allow(dead_code)]
pub fn render_prerequisites(app: &App, frame: &mut Frame) {
    let area = frame.area();

    let dialog_width = 70.min(area.width.saturating_sub(4));
    let dialog_height = 26.min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let block = Block::default()
        .title(" GPU Passthrough Prerequisites ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    let status = app.multi_gpu_status.as_ref();

    let mut lines: Vec<Line> = Vec::new();

    lines.push(Line::styled(
        "GPU Passthrough Prerequisites",
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ));
    lines.push(Line::raw(""));

    if let Some(status) = status {
        // IOMMU check
        let iommu_icon = if status.iommu_enabled { " OK " } else { "FAIL" };
        let iommu_color = if status.iommu_enabled {
            Color::Green
        } else {
            Color::Red
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("[{}] ", iommu_icon),
                Style::default().fg(iommu_color),
            ),
            Span::raw("IOMMU enabled in kernel"),
        ]));
        if !status.iommu_enabled {
            lines.push(Line::styled(
                "    Add intel_iommu=on or amd_iommu=on to kernel parameters",
                Style::default().fg(Color::Yellow),
            ));
        }

        // VFIO check
        let vfio_icon = if status.vfio_loaded { " OK " } else { "FAIL" };
        let vfio_color = if status.vfio_loaded {
            Color::Green
        } else {
            Color::Red
        };
        lines.push(Line::from(vec![
            Span::styled(format!("[{}] ", vfio_icon), Style::default().fg(vfio_color)),
            Span::raw("VFIO modules loaded"),
        ]));
        if !status.vfio_loaded {
            lines.push(Line::styled(
                "    Run: sudo modprobe vfio-pci",
                Style::default().fg(Color::Yellow),
            ));
        }

        // GPU availability
        let gpu_available = !status.passthrough_gpus.is_empty();
        let gpu_icon = if gpu_available { " OK " } else { "FAIL" };
        let gpu_color = if gpu_available {
            Color::Green
        } else {
            Color::Red
        };
        lines.push(Line::from(vec![
            Span::styled(format!("[{}] ", gpu_icon), Style::default().fg(gpu_color)),
            Span::raw(format!(
                "Secondary GPU available ({} found)",
                status.passthrough_gpus.len()
            )),
        ]));

        if let Some(ref boot_vga) = status.boot_vga {
            lines.push(Line::styled(
                format!(
                    "    Boot VGA: {} (cannot be passed through)",
                    boot_vga.display_name()
                ),
                Style::default().fg(Color::DarkGray),
            ));
        }

        for gpu in &status.passthrough_gpus {
            let driver_status = if gpu.is_vfio_bound() {
                "vfio-pci"
            } else {
                gpu.driver.as_deref().unwrap_or("no driver")
            };
            lines.push(Line::styled(
                format!("    {} [{}]", gpu.display_name(), driver_status),
                Style::default().fg(Color::Cyan),
            ));
        }

        // Warnings
        if !status.warnings.is_empty() {
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                "Warnings:",
                Style::default().fg(Color::Yellow),
            ));
            for warning in &status.warnings {
                lines.push(Line::styled(
                    format!("  - {}", warning),
                    Style::default().fg(Color::Yellow),
                ));
            }
        }

        // VFIO binding info
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "VFIO Driver Binding:",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::raw(
            "  Devices are automatically bound to vfio-pci at launch",
        ));
        lines.push(Line::raw(
            "  and restored to their original driver on VM exit.",
        ));
        lines.push(Line::styled(
            "  Requires authentication via pkexec (polkit) or sudo.",
            Style::default().fg(Color::Yellow),
        ));

        // Looking Glass info
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "For Looking Glass:",
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
        lines.push(Line::raw("  - Install looking-glass-client on host"));
        lines.push(Line::raw("  - Install Looking Glass Host in guest VM"));
        lines.push(Line::raw("  - Connect HDMI/DP dummy plug to guest GPU"));
    } else {
        lines.push(Line::styled(
            "Unable to check prerequisites",
            Style::default().fg(Color::Red),
        ));
    }

    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "[Press any key to close]",
        Style::default().fg(Color::DarkGray),
    ));

    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    frame.render_widget(para, inner);
}

/// Whether a PCI device should appear in the passthrough list.
///
/// Standard passthrough candidates (USB/network/storage/audio) always qualify.
/// When multi-GPU passthrough is enabled, GPUs and other members of a GPU's
/// IOMMU group are also shown — but infrastructure devices (host/PCI bridges,
/// etc.) are always excluded, since the kernel rejects binding them to vfio-pci
/// and doing so aborts the passthrough script (#58).
fn is_relevant_pci_device(
    device: &PciDevice,
    gpu_enabled: bool,
    all_devices: &[PciDevice],
) -> bool {
    if device.is_passthrough_candidate() {
        return true;
    }
    if gpu_enabled {
        !device.is_infrastructure()
            && (device.is_gpu()
                || device.is_audio()
                || (device.iommu_group.is_some() && is_device_in_gpu_group(device, all_devices)))
    } else {
        false
    }
}

/// Check if a device is in the same IOMMU group as any GPU
fn is_device_in_gpu_group(device: &PciDevice, all_devices: &[PciDevice]) -> bool {
    if let Some(group) = device.iommu_group {
        for d in all_devices {
            if d.is_gpu() && d.iommu_group == Some(group) && d.address != device.address {
                return true;
            }
        }
    }
    false
}

/// Truncate a string to max_len characters, adding "..." if truncated
fn truncate_str(s: &str, max_len: usize) -> String {
    // Count and cut by characters: slicing at a byte offset panics when a
    // pci.ids name has a multi-byte character at the cut.
    if s.chars().count() <= max_len {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_len.saturating_sub(3)).collect();
        format!("{cut}...")
    }
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

/// Handle key input for PCI passthrough screen
pub fn handle_key(app: &mut App, key: crossterm::event::KeyEvent) -> anyhow::Result<()> {
    use crossterm::event::KeyCode;

    let gpu_enabled = app.config.enable_multi_gpu_passthrough;

    // Get relevant devices for navigation (must match render filter)
    let relevant_indices: Vec<usize> = app
        .pci_devices
        .iter()
        .enumerate()
        .filter(|(_, d)| is_relevant_pci_device(d, gpu_enabled, &app.pci_devices))
        .map(|(i, _)| i)
        .collect();

    match key.code {
        KeyCode::Esc => {
            if app.pci_selection_dirty() {
                app.push_screen(Screen::Confirm(ConfirmAction::UnsavedChanges(
                    UnsavedKind::Pci,
                )));
            } else {
                app.selected_menu_item = 0; // Reset for management menu
                app.pop_screen();
            }
        }
        KeyCode::Char('j') | KeyCode::Down => {
            // Find current position in relevant devices
            if let Some(current_pos) = relevant_indices
                .iter()
                .position(|&i| i == app.selected_menu_item)
            {
                if current_pos < relevant_indices.len().saturating_sub(1) {
                    app.selected_menu_item = relevant_indices[current_pos + 1];
                }
            } else if !relevant_indices.is_empty() {
                app.selected_menu_item = relevant_indices[0];
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if let Some(current_pos) = relevant_indices
                .iter()
                .position(|&i| i == app.selected_menu_item)
            {
                if current_pos > 0 {
                    app.selected_menu_item = relevant_indices[current_pos - 1];
                }
            } else if !relevant_indices.is_empty() {
                app.selected_menu_item = relevant_indices[0];
            }
        }
        KeyCode::Char(' ') => {
            // Only devices shown in the list can be toggled. The cursor can
            // point at a hidden one (e.g. right after the screen opens).
            if !relevant_indices.contains(&app.selected_menu_item) {
                if let Some(&first) = relevant_indices.first() {
                    app.selected_menu_item = first;
                }
                return Ok(());
            }
            // Space is the sole toggle; Enter saves (see below) so pressing
            // Enter to "confirm" a selection no longer toggles it back off (#52).
            let added_siblings = app.toggle_pci_device(app.selected_menu_item);
            if !added_siblings.is_empty() {
                let addrs: Vec<String> = added_siblings
                    .iter()
                    .filter_map(|&i| app.pci_devices.get(i).map(|d| d.address.clone()))
                    .collect();
                app.set_status(format!(
                    "Auto-included IOMMU group sibling{}: {}",
                    if addrs.len() == 1 { "" } else { "s" },
                    addrs.join(", ")
                ));
            }
        }
        KeyCode::Char('g') | KeyCode::Char('G') if gpu_enabled => {
            // Auto-select current GPU and its audio pair
            if let Some(device) = app.pci_devices.get(app.selected_menu_item) {
                if device.is_gpu() && !device.is_boot_vga {
                    app.auto_select_gpu(app.selected_menu_item);
                }
            }
        }
        KeyCode::Char('a') | KeyCode::Char('A') => {
            // Auto-include any IOMMU group siblings missing from the current selection.
            // Useful when restoring a partial selection saved by an older build, or
            // when the user deselected a sibling and wants to undo it.
            let mut total_added = 0;
            let current: Vec<usize> = app.selected_pci_devices.clone();
            for idx in current {
                total_added += app.auto_include_iommu_siblings(idx).len();
            }
            if total_added > 0 {
                app.set_status(format!(
                    "Auto-included {} IOMMU group sibling{}",
                    total_added,
                    if total_added == 1 { "" } else { "s" }
                ));
            } else {
                app.set_status("Selection is already IOMMU-group complete".to_string());
            }
        }
        KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Enter => {
            save_selection_and_report(app);
        }
        KeyCode::Char('p') | KeyCode::Char('P') if gpu_enabled => {
            // Refresh and show GPU prerequisites
            app.multi_gpu_status = Some(crate::hardware::check_multi_gpu_passthrough_status());
            // We'll need a separate screen state for prerequisites
            // For now, just refresh the status
            app.set_status("GPU prerequisites refreshed");
        }
        _ => {}
    }

    Ok(())
}

/// Index of the first device the screen lists, for the initial cursor.
pub(crate) fn first_relevant_index(app: &App) -> usize {
    let gpu_enabled = app.config.enable_multi_gpu_passthrough;
    app.pci_devices
        .iter()
        .position(|d| is_relevant_pci_device(d, gpu_enabled, &app.pci_devices))
        .unwrap_or(0)
}

/// Save the current PCI selection to launch.sh and report the outcome via the
/// status line. Shared by the `s` key and the unsaved-changes prompt.
pub(crate) fn save_selection_and_report(app: &mut App) {
    // Pre-save viability check: if any selected device's IOMMU group has
    // unselected non-infrastructure siblings, QEMU will refuse to start with
    // "Group N is not viable." Refuse to save and tell the user how to fix it.
    // This lives here, not in the key handler, so the unsaved-changes prompt's
    // Save cannot bypass it; the selection stays dirty and the screen open.
    let gaps = app.pci_viability_gaps();
    if !gaps.is_empty() {
        let summary: Vec<String> = gaps
            .iter()
            .map(|(addr, missing)| format!("{} needs [{}]", addr, missing.join(", ")))
            .collect();
        app.set_status(format!(
            "IOMMU group not viable — press 'a' to auto-include siblings, or select manually. {}",
            summary.join("; ")
        ));
        return;
    }

    match save_pci_passthrough(app) {
        Ok(count) => {
            let mut status_msg = if count > 0 {
                format!(
                    "Saved {} PCI device(s) to launch.sh (will use pkexec/sudo for VFIO binding)",
                    count
                )
            } else {
                "Cleared PCI passthrough from launch.sh".to_string()
            };
            // Reload script
            app.reload_selected_vm_script();

            // Regenerate single-GPU scripts if they exist
            if let Some(vm) = app.selected_vm() {
                if crate::hardware::scripts_exist(&vm.path) {
                    // Try with in-memory config first, fall back to saved config
                    let regen_result = if let Some(config) = app.single_gpu_config.as_ref() {
                        crate::vm::single_gpu_scripts::regenerate_if_exists(vm, config)
                    } else {
                        crate::vm::single_gpu_scripts::regenerate_from_saved_config(vm)
                    };

                    match regen_result {
                        Ok(true) => {
                            status_msg.push_str("; single-GPU scripts regenerated");
                        }
                        Ok(false) => {} // Scripts don't exist, nothing to regenerate
                        Err(e) => {
                            status_msg.push_str(&format!(
                                "; warning: failed to regenerate single-GPU scripts: {}",
                                e
                            ));
                        }
                    }
                }
            }

            app.set_status(status_msg);
            // Saved state is now the baseline; no unsaved changes remain.
            app.snapshot_pci_baseline();
        }
        Err(e) => {
            app.set_status(format!("Error saving PCI config: {}", e));
        }
    }
}

/// Save PCI passthrough configuration to the VM's launch.sh
fn save_pci_passthrough(app: &App) -> anyhow::Result<usize> {
    let vm = app
        .selected_vm()
        .ok_or_else(|| anyhow::anyhow!("No VM selected"))?;

    let devices: Vec<&PciDevice> = app
        .selected_pci_devices
        .iter()
        .filter_map(|&i| app.pci_devices.get(i))
        .collect();

    let count = devices.len();

    // Read current launch.sh
    let script_path = &vm.launch_script;
    let content = std::fs::read_to_string(script_path)?;

    // Remove existing PCI passthrough section
    let content = remove_pci_section(&content);

    // Generate new PCI passthrough section
    let pci_section = generate_pci_section(&devices);

    // Insert the new section
    let new_content = insert_pci_section(&content, &pci_section);

    // Write back
    std::fs::write(script_path, new_content)?;

    Ok(count)
}

// Markers for PCI passthrough section in launch.sh
const PCI_MARKER_START: &str = "# >>> PCI Passthrough (managed by vm-curator) >>>";
const PCI_MARKER_END: &str = "# <<< PCI Passthrough <<<";

fn remove_pci_section(content: &str) -> String {
    let mut result = String::new();
    let mut in_pci_section = false;

    for line in content.lines() {
        if line.trim() == PCI_MARKER_START {
            in_pci_section = true;
            continue;
        }
        if line.trim() == PCI_MARKER_END {
            in_pci_section = false;
            continue;
        }
        if !in_pci_section {
            // Also remove any $PCI_PASSTHROUGH_ARGS references
            let cleaned_line = line
                .replace(" $PCI_PASSTHROUGH_ARGS", "")
                .replace("$PCI_PASSTHROUGH_ARGS ", "")
                .replace("$PCI_PASSTHROUGH_ARGS", "");
            result.push_str(&cleaned_line);
            result.push('\n');
        }
    }

    while result.ends_with("\n\n") {
        result.pop();
    }

    result
}

fn generate_pci_section(devices: &[&PciDevice]) -> String {
    if devices.is_empty() {
        return String::new();
    }

    let mut section = String::new();
    section.push_str(PCI_MARKER_START);
    section.push('\n');

    // Generate the passthrough args
    let args = crate::hardware::generate_passthrough_args(
        &devices.iter().map(|d| (*d).clone()).collect::<Vec<_>>(),
    );

    section.push_str("PCI_PASSTHROUGH_ARGS=\"");
    section.push_str(&args.join(" "));
    section.push_str("\"\n");

    // Generate PCI device list for VFIO binding
    section.push_str("PCI_DEVICES=(");
    for (i, dev) in devices.iter().enumerate() {
        if i > 0 {
            section.push(' ');
        }
        section.push_str(&format!("\"{}\"", dev.address));
    }
    section.push_str(")\n");
    section.push_str("declare -A PCI_ORIG_DRIVERS\n");
    section.push('\n');

    // Everything the bind/restore steps print is mirrored to passthrough.log in
    // the VM directory. TUI launches discard the script's stdout, which left
    // users with no way to see what the bind step was doing when it failed —
    // the log makes the diagnostics reachable after the fact (#25).
    section.push_str(r#"PCI_LOG="${VM_DIR:-$(dirname "$(readlink -f "$0")")}/passthrough.log"
{ echo "=== vm-curator PCI passthrough log — $(date) ==="; } > "$PCI_LOG" 2>/dev/null || PCI_LOG=/dev/null
_pci_log() { printf '%s\n' "$*" | tee -a "$PCI_LOG"; }
"#);
    section.push('\n');

    // Verbose mode: rerun with VM_CURATOR_DEBUG=1 ./launch.sh to trace every
    // sysfs write. Useful for diagnosing binding hangs.
    section.push_str(
        r#"# Set VM_CURATOR_DEBUG=1 to trace every sysfs write done during VFIO binding.
if [[ "${VM_CURATOR_DEBUG:-0}" == "1" ]]; then
    set -x
fi
"#,
    );
    section.push('\n');

    // Helper to run sysfs commands with privilege escalation. Stderr is intentionally
    // not redirected so kernel-level errors (e.g., "Device or resource busy" from
    // unbind) reach the user.
    section.push_str(
        r#"_pci_elevated() {
    if [[ $EUID -eq 0 ]]; then
        sh -c "$1"
    elif command -v pkexec >/dev/null 2>&1; then
        pkexec sh -c "$1"
    elif command -v sudo >/dev/null 2>&1; then
        sudo sh -c "$1"
    else
        echo "Error: Root privileges required to bind PCI devices to vfio-pci" >&2
        echo "Install polkit (pkexec) or run with sudo" >&2
        return 1
    fi
}
"#,
    );

    // Wait for a device to land at the expected driver. The original "sleep 0.5"
    // was a guess; this polls /sys until we see vfio-pci (or a 5s timeout).
    section.push_str(
        r#"_wait_driver() {
    local dev="$1"
    local target="$2"
    local timeout_tenths="${3:-50}"
    local i=0
    while (( i < timeout_tenths )); do
        local link="/sys/bus/pci/devices/$dev/driver"
        if [[ -L "$link" ]] && [[ "$(basename "$(readlink "$link")")" == "$target" ]]; then
            return 0
        fi
        sleep 0.1
        i=$((i + 1))
    done
    return 1
}
"#,
    );

    // VFIO bind: per-device echos run inside the elevated shell so each step is
    // visible in real time, and every unbind is wrapped in `timeout` — an unbind
    // of a GPU the compositor still holds blocks in the kernel FOREVER, which
    // showed up as "entered my password, then nothing, can't Ctrl-C" (#25).
    // For GPU drivers we first nudge the compositor with a fake udev "remove"
    // event (works with Mutter/KWin/wlroots) and pre-set driver_override, so if
    // the unbind still times out we can fall back to PCI remove+rescan, which
    // rebinds the device straight to vfio-pci.
    // The commands are still concatenated into ONE elevated invocation so there
    // is only a single auth prompt.
    section.push_str(crate::vm::lifecycle::VFIO_ACCESS_HELPERS);
    section.push_str(r#"bind_vfio() {
    local bind_cmds=""
    local need_bind=0
    for dev in "${PCI_DEVICES[@]}"; do
        local dev_path="/sys/bus/pci/devices/$dev"
        local driver_link="$dev_path/driver"
        if [[ ! -d "$dev_path" ]]; then
            _pci_log "Warning: PCI device $dev not found, skipping"
            continue
        fi
        if [[ "$(cat "$dev_path/boot_vga" 2>/dev/null)" == "1" ]]; then
            _pci_log "ERROR: $dev is the boot VGA device — the GPU driving this display."
            _pci_log "Unbinding it would freeze or kill your desktop session. Use the"
            _pci_log "Single GPU Passthrough workflow for that GPU (it stops the display"
            _pci_log "manager first), or select a secondary GPU here."
            return 1
        fi
        local current=""
        if [[ -L "$driver_link" ]]; then
            current=$(basename "$(readlink "$driver_link")")
            PCI_ORIG_DRIVERS[$dev]="$current"
            if [[ "$current" == "vfio-pci" ]]; then
                _pci_log "$dev already bound to vfio-pci"
                continue
            fi
        fi
        need_bind=1
        if [[ -z "$current" ]]; then
            bind_cmds+="echo 'Binding $dev to vfio-pci (no current driver)...'; "
            bind_cmds+="echo 'vfio-pci' > '$dev_path/driver_override'; "
        else
            case "$current" in
            nvidia|amdgpu|nouveau|radeon|i915|xe)
                if [[ "$current" == "nvidia" ]]; then
                    bind_cmds+="systemctl stop nvidia-persistenced 2>/dev/null; "
                fi
                bind_cmds+="echo 'Releasing GPU $dev from $current...'; "
                bind_cmds+="for card in '$dev_path'/drm/card*; do [ -d \"\$card\" ] && echo remove > \"\$card/uevent\" 2>/dev/null; done; sleep 1; "
                bind_cmds+="echo 'vfio-pci' > '$dev_path/driver_override'; "
                bind_cmds+="if timeout -k 2 10 sh -c \"echo '$dev' > '$driver_link/unbind'\"; then "
                bind_cmds+="echo 'Unbound $dev from $current'; else "
                bind_cmds+="echo 'Unbind of $dev timed out ($current is holding it) — falling back to PCI remove+rescan...'; "
                bind_cmds+="timeout -k 2 10 sh -c \"echo 1 > '$dev_path/remove'\" 2>/dev/null; sleep 1; "
                bind_cmds+="echo 1 > /sys/bus/pci/rescan; sleep 2; fi; "
                ;;
            *)
                bind_cmds+="echo 'Unbinding $dev from $current...'; "
                bind_cmds+="timeout -k 2 10 sh -c \"echo '$dev' > '$driver_link/unbind'\" || echo 'Warning: unbind of $dev timed out'; "
                bind_cmds+="echo 'vfio-pci' > '$dev_path/driver_override'; "
                ;;
            esac
        fi
        bind_cmds+="echo '$dev' > /sys/bus/pci/drivers_probe 2>/dev/null; "
    done
    # QEMU runs as this user, not root: it also needs access to the devices'
    # /dev/vfio group nodes and an unlimited locked-memory limit (issue #116).
    # Both are granted in the same elevated call, so there is still one prompt.
    local access_cmds=""
    if (( need_bind )) || ! _vfio_access_ok; then
        access_cmds=$(_vfio_access_cmds)
    fi
    if (( need_bind )) || [[ -n "$access_cmds" ]]; then
        if (( need_bind )); then
            _pci_log "Binding PCI devices to vfio-pci (root required — expect one auth prompt)..."
        else
            _pci_log "Granting this user access to the VFIO devices (root required — expect one auth prompt)..."
        fi
        _pci_elevated "$bind_cmds$access_cmds" 2>&1 | tee -a "$PCI_LOG"
        if [[ ${PIPESTATUS[0]} -ne 0 ]]; then
            _pci_log "ERROR: elevated bind step failed — see $PCI_LOG"
            return 1
        fi
        # Confirm each device actually landed at vfio-pci. A failure here usually
        # means the IOMMU group has unbound siblings, or a driver refused to let go.
        for dev in "${PCI_DEVICES[@]}"; do
            if [[ "${PCI_ORIG_DRIVERS[$dev]:-}" == "vfio-pci" ]]; then
                continue
            fi
            if ! _wait_driver "$dev" "vfio-pci" 50; then
                _pci_log "ERROR: $dev did not bind to vfio-pci within 5s"
                _pci_log "  Current driver: $(basename "$(readlink /sys/bus/pci/devices/$dev/driver 2>/dev/null)" 2>/dev/null || echo 'none')"
                _pci_log "  If this GPU is driving your display, use Single GPU Passthrough instead."
                _pci_log "  Full diagnostics: $PCI_LOG (rerun with VM_CURATOR_DEBUG=1 for a trace)"
                return 1
            fi
        done
        (( need_bind )) && _pci_log "All PCI devices bound to vfio-pci."
    fi
    return 0
}
"#,
    );

    // VFIO restore: drop the silent stderr redirect so cleanup failures surface.
    // The "|| true" on unbind keeps a benign "device already unbound" from
    // killing the rest of the restore.
    // Restore is GPU-aware: GPUs go through PCI remove+rescan (more reliable
    // than a bare rebind for display drivers), get a udev "add" event so the
    // compositor notices the card returning, and nvidia-persistenced is
    // restarted. Every unbind/remove is timeout-wrapped — cleanup must never
    // hang the exit path (#25).
    section.push_str(r#"restore_pci() {
    local restore_cmds=""
    local restart_persistenced=0
    for dev in "${PCI_DEVICES[@]}"; do
        local dev_path="/sys/bus/pci/devices/$dev"
        local orig="${PCI_ORIG_DRIVERS[$dev]:-}"
        if [[ -z "$orig" ]] || [[ "$orig" == "vfio-pci" ]]; then
            continue
        fi
        case "$orig" in
        nvidia|amdgpu|nouveau|radeon|i915|xe)
            _pci_log "Restoring GPU $dev to $orig (PCI remove+rescan)..."
            restore_cmds+="timeout -k 2 10 sh -c \"echo '$dev' > '$dev_path/driver/unbind'\" 2>/dev/null; "
            restore_cmds+="echo '' > '$dev_path/driver_override' 2>/dev/null; "
            restore_cmds+="timeout -k 2 10 sh -c \"echo 1 > '$dev_path/remove'\" 2>/dev/null; sleep 1; "
            restore_cmds+="echo 1 > /sys/bus/pci/rescan; sleep 2; "
            restore_cmds+="for card in '$dev_path'/drm/card*; do [ -d \"\$card\" ] && echo add > \"\$card/uevent\" 2>/dev/null; done; "
            if [[ "$orig" == "nvidia" ]]; then
                restart_persistenced=1
            fi
            ;;
        *)
            _pci_log "Restoring $dev to $orig..."
            restore_cmds+="timeout -k 2 10 sh -c \"echo '$dev' > '$dev_path/driver/unbind'\" || true; "
            restore_cmds+="echo '' > '$dev_path/driver_override'; "
            restore_cmds+="echo '$dev' > /sys/bus/pci/drivers_probe; "
            ;;
        esac
    done
    if (( restart_persistenced )); then
        restore_cmds+="systemctl start nvidia-persistenced 2>/dev/null; "
    fi
    if [[ -n "$restore_cmds" ]]; then
        _pci_log "Restoring PCI devices to their original drivers (auth may be requested again)..."
        if [[ $EUID -eq 0 ]]; then
            sh -c "$restore_cmds" 2>&1 | tee -a "$PCI_LOG"
        elif sudo -n true 2>/dev/null; then
            sudo sh -c "$restore_cmds" 2>&1 | tee -a "$PCI_LOG"
        elif command -v pkexec >/dev/null 2>&1; then
            pkexec sh -c "$restore_cmds" 2>&1 | tee -a "$PCI_LOG"
        else
            _pci_log "Warning: Could not restore PCI devices (no cached credentials)"
            _pci_log "Devices will be restored on next reboot, or run: sudo modprobe -r vfio-pci"
        fi
    fi
}
"#,
    );

    // Hook restore_pci into exit cleanup, then bind devices
    // The trap/cleanup setup must happen before bind_vfio so partially-bound
    // devices get restored if binding fails partway through
    section.push_str(
        r#"if declare -f cleanup >/dev/null 2>&1; then
    eval "$(declare -f cleanup | sed '1s/cleanup/_pci_pre_cleanup/')"
    cleanup() { restore_pci; _pci_pre_cleanup; }
else
    trap 'restore_pci' EXIT
fi
bind_vfio || exit 1
"#,
    );

    section.push_str(PCI_MARKER_END);
    section.push('\n');

    section
}

fn insert_pci_section(content: &str, pci_section: &str) -> String {
    crate::vm::lifecycle::insert_args_section(content, pci_section, "$PCI_PASSTHROUGH_ARGS")
}

#[cfg(test)]
#[path = "tests/pci_passthrough.rs"]
mod tests;
