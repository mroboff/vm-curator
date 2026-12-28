//! Terminal rendering and input dispatch.
//!
//! This module is the front-end event loop: [`run`] drives the draw/poll cycle,
//! the render path matches on [`crate::app::Screen`] and delegates to the
//! per-screen modules in [`screens`], and the key/mouse handlers route input the
//! same way. Reusable rendering pieces live in [`widgets`]. Screen-specific layout
//! and input logic stays in the individual `screens::*` modules; this file is the
//! dispatcher that ties them to the [`crate::app::App`] state.

pub mod screens;
pub mod widgets;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::backend::CrosstermBackend;
use ratatui::prelude::*;
use std::io::Stdout;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::app::{
    App, BackgroundResult, ConfirmAction, InputMode, Screen, TextInputContext, UnsavedKind,
};
use crate::vm::{launch_vm_with_error_check, BootMode};
use std::thread;

const INVALID_RESIZE_SIZE: &str = "Enter a whole number of GiB greater than zero";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResizeTarget {
    vm_id: String,
    disk_path: PathBuf,
}

fn resize_targets(
    vm: Option<&crate::vm::DiscoveredVm>,
    is_running: bool,
) -> std::result::Result<Vec<ResizeTarget>, &'static str> {
    if is_running {
        return Err("Stop the VM before resizing its disk");
    }
    let vm = vm.ok_or("No VM selected")?;
    let virtual_disks = vm
        .config
        .disks
        .iter()
        .filter(|disk| disk.role == crate::vm::qemu_config::DiskRole::System)
        .filter(|disk| !disk.is_physical_device());
    let mut targets = Vec::new();
    for disk in virtual_disks {
        if !targets
            .iter()
            .any(|target: &ResizeTarget| target.disk_path == disk.path)
        {
            targets.push(ResizeTarget {
                vm_id: vm.id.clone(),
                disk_path: disk.path.clone(),
            });
        }
    }

    if targets.is_empty()
        && vm.config.disks.iter().any(|disk| {
            disk.role == crate::vm::qemu_config::DiskRole::System && disk.is_physical_device()
        })
    {
        return Err("Physical disks cannot be resized here");
    }
    if targets.is_empty() {
        return Err("No virtual system disk found");
    }

    Ok(targets)
}

fn parse_resize_size_gib(input: &str) -> std::result::Result<u64, &'static str> {
    match input.trim().parse::<u64>() {
        Ok(size) if size > 0 => Ok(size),
        _ => Err(INVALID_RESIZE_SIZE),
    }
}

fn prepare_resize_dialog(
    target: ResizeTarget,
    inspect: impl FnOnce(&std::path::Path) -> Result<crate::commands::qemu_img::DiskImageInfo>,
) -> std::result::Result<(ResizeTarget, u64), String> {
    let info = inspect(&target.disk_path)
        .map_err(|error| format!("Could not inspect selected disk: {error}"))?;
    Ok((target, info.virtual_size))
}

fn resize_target_at(vm_id: &str, disk_paths: &[PathBuf], selected: usize) -> Option<ResizeTarget> {
    disk_paths.get(selected).map(|disk_path| ResizeTarget {
        vm_id: vm_id.to_string(),
        disk_path: disk_path.clone(),
    })
}

fn resize_size_screen(
    target: ResizeTarget,
    inspect: impl FnOnce(&std::path::Path) -> Result<crate::commands::qemu_img::DiskImageInfo>,
) -> std::result::Result<Screen, String> {
    let (target, current_size_bytes) = prepare_resize_dialog(target, inspect)?;
    Ok(Screen::TextInput(TextInputContext::ResizeVmDisk {
        vm_id: target.vm_id,
        disk_path: target.disk_path,
        current_size_bytes,
    }))
}

fn begin_resize_workflow(
    vm: Option<&crate::vm::DiscoveredVm>,
    is_running: bool,
    inspect: impl FnOnce(&std::path::Path) -> Result<crate::commands::qemu_img::DiskImageInfo>,
) -> std::result::Result<Screen, String> {
    let mut targets = resize_targets(vm, is_running).map_err(str::to_string)?;
    if targets.len() == 1 {
        return resize_size_screen(targets.pop().expect("one resize target"), inspect);
    }

    let vm_id = targets
        .first()
        .expect("resize_targets never returns an empty list")
        .vm_id
        .clone();
    let disk_paths = targets.into_iter().map(|target| target.disk_path).collect();
    Ok(Screen::ResizeDiskPicker {
        vm_id,
        disk_paths,
        selected: 0,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum ResizePickerOutcome {
    NoChange,
    Cancel,
    Select(usize),
    OpenSizeDialog(Screen),
    Error(String),
}

fn resize_picker_outcome(
    screen: &Screen,
    key: KeyCode,
    is_running: bool,
    inspect: impl FnOnce(&std::path::Path) -> Result<crate::commands::qemu_img::DiskImageInfo>,
) -> ResizePickerOutcome {
    let Screen::ResizeDiskPicker {
        vm_id,
        disk_paths,
        selected,
    } = screen
    else {
        return ResizePickerOutcome::Error("No virtual system disk selected".to_string());
    };

    match key {
        KeyCode::Esc => ResizePickerOutcome::Cancel,
        KeyCode::Char('j') | KeyCode::Down => ResizePickerOutcome::Select(
            selected
                .saturating_add(1)
                .min(disk_paths.len().saturating_sub(1)),
        ),
        KeyCode::Char('k') | KeyCode::Up => ResizePickerOutcome::Select(selected.saturating_sub(1)),
        KeyCode::Enter => {
            let Some(target) = resize_target_at(vm_id, disk_paths, *selected) else {
                return ResizePickerOutcome::Error("No virtual system disk selected".to_string());
            };
            if is_running {
                return ResizePickerOutcome::Error(
                    "Stop the VM before resizing its disk".to_string(),
                );
            }
            match resize_size_screen(target, inspect) {
                Ok(screen) => ResizePickerOutcome::OpenSizeDialog(screen),
                Err(message) => ResizePickerOutcome::Error(message),
            }
        }
        _ => ResizePickerOutcome::NoChange,
    }
}

fn execute_resize_request(
    target: &ResizeTarget,
    input: &str,
    is_running: bool,
    resize: impl FnOnce(&std::path::Path, u64) -> Result<()>,
) -> std::result::Result<u64, String> {
    let new_size_gib = parse_resize_size_gib(input).map_err(str::to_string)?;
    if is_running {
        return Err("Stop the VM before resizing its disk".to_string());
    }
    resize(&target.disk_path, new_size_gib)
        .map_err(|error| format!("Could not resize disk: {error}"))?;
    Ok(new_size_gib)
}

fn execute_resize_input(
    context: &TextInputContext,
    input: &str,
    is_running: bool,
    resize: impl FnOnce(&std::path::Path, u64) -> Result<()>,
) -> Option<std::result::Result<u64, String>> {
    let TextInputContext::ResizeVmDisk {
        vm_id, disk_path, ..
    } = context
    else {
        return None;
    };
    let target = ResizeTarget {
        vm_id: vm_id.clone(),
        disk_path: disk_path.clone(),
    };
    Some(execute_resize_request(&target, input, is_running, resize))
}

fn text_input_contents(context: &TextInputContext, input: &str) -> String {
    match context {
        TextInputContext::ResizeVmDisk {
            disk_path,
            current_size_bytes,
            ..
        } => {
            const GIB: f64 = (1024 * 1024 * 1024) as f64;
            format!(
                "Disk: {}\nCurrent: {:.2} GiB  New total: {input}_ GiB\n\nExpand the partition/filesystem inside the guest afterward.",
                disk_path.display(),
                *current_size_bytes as f64 / GIB,
            )
        }
        _ => format!("{input}_"),
    }
}

/// Run the TUI application
pub fn run(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut App) -> Result<()> {
    loop {
        terminal.draw(|frame| render(app, frame))?;

        // Check for status message expiry
        app.check_status_expiry();

        // Check for background operation results
        app.check_background_results();

        // Check for VM status updates from background thread
        app.check_vm_status();

        // Poll with timeout to allow periodic checks
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) => {
                    // Ignore input while loading
                    if !app.loading {
                        handle_key(app, key)?;
                    }
                }
                Event::Mouse(mouse) => {
                    if !app.loading {
                        handle_mouse(app, mouse)?;
                    }
                }
                _ => {}
            }
        }

        if app.should_quit {
            break;
        }
    }

    Ok(())
}

/// Handle mouse input
fn handle_mouse(app: &mut App, mouse: MouseEvent) -> Result<()> {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if app.screen == Screen::MainMenu {
                app.select_prev();
            }
        }
        MouseEventKind::ScrollDown => {
            if app.screen == Screen::MainMenu {
                app.select_next();
            }
        }
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => match &app.screen {
            Screen::MainMenu => {
                handle_main_menu_click(app, mouse.column, mouse.row)?;
            }
            Screen::Confirm(action) => {
                handle_confirm_click(app, action.clone(), mouse.column, mouse.row)?;
            }
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

/// Handle mouse click in the main menu
fn handle_main_menu_click(app: &mut App, click_x: u16, click_y: u16) -> Result<()> {
    if let Ok((term_width, term_height)) = crossterm::terminal::size() {
        // Main layout: title (3), content (rest), help (3)
        let title_height = 3u16;
        let help_height = 3u16;
        let content_y = title_height;
        let content_height = term_height.saturating_sub(title_height + help_height);

        // VM list is 40% of content width on the left
        let list_width = (term_width * 40) / 100;

        // List area with borders: inner area starts at +1 from each edge
        let list_inner_x = 1u16;
        let list_inner_y = content_y + 1; // +1 for block border
        let list_inner_width = list_width.saturating_sub(2);
        let list_inner_height = content_height.saturating_sub(2);

        // Check if click is within the list inner area
        if click_x >= list_inner_x
            && click_x < list_inner_x + list_inner_width
            && click_y >= list_inner_y
            && click_y < list_inner_y + list_inner_height
        {
            // Calculate which row was clicked. The list may be scrolled, so add
            // the offset the widget recorded during its last render.
            let clicked_row = app.vm_list_offset.get() + (click_y - list_inner_y) as usize;

            // Map clicked row to visual_order index (accounting for header rows)
            if let Some(visual_idx) = widgets::click_row_to_visual_index(
                &app.vms,
                &app.filtered_indices,
                &app.hierarchy,
                &app.metadata,
                &app.visual_order,
                clicked_row,
            ) {
                // If clicking on already-selected VM, show launch confirmation
                if visual_idx == app.selected_vm && app.selected_vm().is_some() {
                    // A plain launch: drop any boot mode left over from a
                    // cancelled Boot Options launch.
                    app.boot_mode = BootMode::Normal;
                    app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                } else {
                    // Otherwise, just select the VM
                    app.selected_vm = visual_idx;
                    app.info_scroll = 0; // Reset scroll when VM changes
                }
            }
        }
    }
    Ok(())
}

/// Handle mouse click in the confirmation dialog
fn handle_confirm_click(
    app: &mut App,
    action: ConfirmAction,
    click_x: u16,
    click_y: u16,
) -> Result<()> {
    // The three-way unsaved-changes prompt has three buttons that don't map
    // onto this two-region click model; require the keyboard (s/d/Esc) and treat
    // any click as a cancel so a stray click never saves or discards.
    // The physical-disk confirmation is destructive for host data and requires
    // an explicit 'y' keypress — a stray click must never confirm it.
    if matches!(
        action,
        ConfirmAction::UnsavedChanges(_) | ConfirmAction::UsePhysicalDisk
    ) {
        app.pop_screen();
        return Ok(());
    }

    if let Ok((term_width, term_height)) = crossterm::terminal::size() {
        let area = Rect::new(0, 0, term_width, term_height);

        // Calculate dialog dimensions (same as ConfirmDialog::render)
        let dialog_width = 50.min(area.width.saturating_sub(4));
        let dialog_height = 8.min(area.height.saturating_sub(4));

        // Calculate centered position
        let dialog_x = area.x + (area.width.saturating_sub(dialog_width)) / 2;
        let dialog_y = area.y + (area.height.saturating_sub(dialog_height)) / 2;

        // Inner area after borders (1 pixel each side)
        let inner_x = dialog_x + 1;
        let inner_y = dialog_y + 1;
        let inner_width = dialog_width.saturating_sub(2);
        let inner_height = dialog_height.saturating_sub(2);

        // Buttons are in the bottom 2 rows of the inner area
        let buttons_y = inner_y + inner_height.saturating_sub(2);

        // Check if click is in the buttons row
        if click_y >= buttons_y && click_y < buttons_y + 2 {
            // Buttons are centered: " Yes (y) "  "  "  " No (n) "
            // Yes button is roughly in the left half, No in the right half
            let center_x = inner_x + inner_width / 2;

            if click_x >= inner_x && click_x < center_x {
                // Clicked on Yes - execute the action
                execute_confirm_action(app, action)?;
            } else if click_x >= center_x && click_x < inner_x + inner_width {
                // Clicked on No - cancel
                app.pop_screen();
            }
        }

        // Allow clicking outside the dialog to cancel
        if click_x < dialog_x
            || click_x >= dialog_x + dialog_width
            || click_y < dialog_y
            || click_y >= dialog_y + dialog_height
        {
            app.pop_screen();
        }
    }
    Ok(())
}

/// Execute a confirmed action (extracted from handle_confirm for reuse)
fn execute_confirm_action(app: &mut App, action: ConfirmAction) -> Result<()> {
    match action {
        // Handled directly in handle_confirm (requires explicit 'y'); never
        // reaches the generic y/Enter path.
        ConfirmAction::UsePhysicalDisk => {
            app.pop_screen();
        }
        ConfirmAction::DeleteNetwork => {
            app.pop_screen();
            screens::network_manager::delete_selected(app);
        }
        ConfirmAction::LaunchVm => {
            // Pop the confirm dialog first
            app.pop_screen();

            if let Some(vm) = app.selected_vm().cloned() {
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status(format!("{} is already running", vm.display_name()));
                } else {
                    // The launcher waits ~0.8 s to see whether QEMU dies at
                    // once; do that off the UI thread. The result is handled
                    // in `App::check_background_results`.
                    let options = app.take_launch_options();
                    let tx = app.background_tx.clone();
                    app.begin_background(format!("Launching {}...", vm.display_name()));
                    thread::spawn(move || {
                        let result = launch_vm_with_error_check(&vm, &options);
                        let _ = tx.send(BackgroundResult::VmLaunched {
                            vm_id: vm.id.clone(),
                            result,
                        });
                    });
                }
            }
        }
        ConfirmAction::ResetVm => {
            if let Some(vm) = app.selected_vm() {
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status("Error: Cannot reset VM while it is running. Please shut down the VM first.");
                } else if let Err(e) = crate::vm::lifecycle::reset_vm(vm) {
                    app.set_status(format!("Error: {}", e));
                } else {
                    app.set_status("VM reset to fresh state");
                }
            }
            app.pop_screen();
            app.pop_screen();
        }
        ConfirmAction::DeleteVm => {
            if let Some(vm) = app.selected_vm().cloned() {
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status("Cannot delete a running VM. Shut it down first.");
                } else if let Err(e) = crate::vm::lifecycle::delete_vm(&vm, false) {
                    app.set_status(format!("Error: {}", e));
                } else {
                    app.set_status(format!("Deleted: {}", vm.display_name()));
                    app.refresh_vms()?;
                }
            }
            app.pop_screen();
            app.pop_screen();
        }
        ConfirmAction::RestoreSnapshot(name) => {
            if let Some(vm) = app.selected_vm() {
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status("Error: Cannot restore snapshot while VM is running. Please shut down the VM first.");
                } else if let Some(disk) = vm.config.primary_disk() {
                    let disk_path = disk.path.clone();
                    let snap_name = name.clone();
                    let tx = app.background_tx.clone();
                    app.loading = true;
                    app.set_status(format!("Restoring snapshot: {}...", name));

                    thread::spawn(move || {
                        let result = crate::vm::restore_snapshot(&disk_path, &snap_name);
                        let _ = tx.send(BackgroundResult::SnapshotRestored {
                            name: snap_name,
                            success: result.is_ok(),
                            error: result.err().map(|e| e.to_string()),
                        });
                    });
                }
            }
            app.pop_screen();
        }
        ConfirmAction::DeleteSnapshot(name) => {
            if let Some(vm) = app.selected_vm() {
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status("Error: Cannot delete snapshot while VM is running. Please shut down the VM first.");
                } else if let Some(disk) = vm.config.primary_disk() {
                    let disk_path = disk.path.clone();
                    let snap_name = name.clone();
                    let tx = app.background_tx.clone();
                    app.loading = true;
                    app.set_status(format!("Deleting snapshot: {}...", name));

                    thread::spawn(move || {
                        let result = crate::vm::delete_snapshot(&disk_path, &snap_name);
                        let _ = tx.send(BackgroundResult::SnapshotDeleted {
                            name: snap_name,
                            success: result.is_ok(),
                            error: result.err().map(|e| e.to_string()),
                        });
                    });
                }
            }
            app.pop_screen();
        }
        ConfirmAction::DiscardScriptChanges => {
            // Discard changes and exit editor
            app.raw_script_scroll = 0;
            app.script_editor_lines.clear();
            app.script_editor_modified = false;
            app.pop_screen(); // Close confirm dialog
            app.pop_screen(); // Close editor
        }
        ConfirmAction::DiscardNotesChanges => {
            // Discard changes and exit notes editor
            app.raw_script_scroll = 0;
            app.script_editor_lines.clear();
            app.script_editor_modified = false;
            app.pop_screen(); // Close confirm dialog
            app.pop_screen(); // Close editor
        }
        ConfirmAction::StopVm => {
            app.pop_screen();
            if let Some(vm) = app.selected_vm().cloned() {
                if let Some(pid) = app.running_vms.get(&vm.id).copied() {
                    match crate::vm::stop_vm_by_pid(pid) {
                        Ok(()) => {
                            app.stopping_vms.insert(vm.id.clone(), Instant::now());
                            app.set_status(format!("Stopping {}...", vm.display_name()));
                        }
                        Err(e) => {
                            app.set_status(format!("Failed to stop {}: {}", vm.display_name(), e));
                        }
                    }
                } else {
                    app.set_status(format!("{} is not running", vm.display_name()));
                }
            }
        }
        ConfirmAction::ForceStopVm => {
            app.pop_screen();
            if let Some(vm) = app.selected_vm().cloned() {
                if let Some(pid) = app.running_vms.get(&vm.id).copied() {
                    match crate::vm::force_stop_vm(pid) {
                        Ok(()) => {
                            app.stopping_vms.remove(&vm.id);
                            app.set_status(format!("Force stopped {}", vm.display_name()));
                        }
                        Err(e) => {
                            app.set_status(format!(
                                "Failed to force stop {}: {}",
                                vm.display_name(),
                                e
                            ));
                        }
                    }
                }
            }
        }
        ConfirmAction::UnsavedChanges(kind) => {
            // Primary action (Enter/click) is Save-and-exit.
            confirm_save_and_exit(app, kind);
        }
    }
    Ok(())
}

/// Progress popup for a background operation (see `App::begin_background`).
/// Drawn over whatever screen started it, with a spinner so it is obvious
/// the application has not hung during a long disk copy.
fn render_busy_overlay(app: &App, frame: &mut Frame) {
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};

    let Some((message, started)) = app.loading_message.as_ref() else {
        return;
    };
    // Don't flash a popup for operations that finish at once.
    let elapsed = started.elapsed();
    if elapsed.as_millis() < 150 {
        return;
    }
    const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    let tick = (elapsed.as_millis() / 100) as usize % SPINNER.len();
    let text = if elapsed.as_secs() >= 3 {
        format!("{} {}  ({}s)", SPINNER[tick], message, elapsed.as_secs())
    } else {
        format!("{} {}", SPINNER[tick], message)
    };

    let area = frame.area();
    let width = (text.chars().count() as u16 + 6).min(area.width);
    let height = 3.min(area.height);
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .style(Style::default().bg(Color::Black));
    let paragraph = Paragraph::new(text)
        .alignment(Alignment::Center)
        .style(Style::default().fg(Color::White))
        .block(block);
    frame.render_widget(paragraph, popup);
}

/// Render a dimming overlay over the entire screen
/// Uses a dark background that the popup's Clear widget will cut through
fn render_dim_overlay(_frame: &mut Frame) {
    // Dimming disabled - causing rendering issues
    // The popup's Clear widget and borders provide sufficient contrast
}

/// Render the current screen
fn render(app: &App, frame: &mut Frame) {
    match &app.screen {
        Screen::MainMenu => screens::main_menu::render(app, frame),
        Screen::Management => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::management::render(app, frame);
        }
        Screen::Configuration => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::configuration::render(app, frame);
        }
        Screen::RawScript => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::configuration::render_raw_script(app, frame);
        }
        Screen::EditNotes => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::configuration::render_edit_notes(app, frame);
        }
        Screen::DetailedInfo => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_detailed_info(app, frame);
        }
        Screen::Snapshots => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::management::render_snapshots(app, frame);
        }
        Screen::BootOptions => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::management::render_boot_options(app, frame);
        }
        Screen::DisplayOptions => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::management::render_display_options(app, frame);
        }
        Screen::UsbDevices => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_usb_devices(app, frame);
        }
        Screen::PciPassthrough => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::pci_passthrough::render(app, frame);
        }
        Screen::SharedFolders => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::shared_folders::render(app, frame);
        }
        Screen::SingleGpuSetup => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::single_gpu_setup::render(app, frame);
        }
        Screen::SingleGpuInstructions => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::single_gpu_setup::render_instructions(app, frame);
        }
        Screen::MultiGpuSetup => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::multi_gpu_setup::render(app, frame);
        }
        Screen::Confirm(action) => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_confirm(app, action, frame);
        }
        Screen::Help => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::help::render(frame);
        }
        Screen::Search => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_search(app, frame);
        }
        Screen::FileBrowser => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_file_browser(app, frame);
        }
        Screen::TextInput(context) => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_text_input(app, context, frame);
        }
        Screen::ResizeDiskPicker { .. } => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::resize_disk_picker::render(app, frame);
        }
        Screen::ErrorDialog => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            render_error_dialog(app, frame);
        }
        Screen::CreateWizard => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::create_wizard::render(app, frame);
        }
        Screen::CreateWizardCustomOs => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::create_wizard::render_custom_os(app, frame);
        }
        Screen::CreateWizardDownload => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::create_wizard::render_download(app, frame);
        }
        Screen::NetworkSettings => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::network_settings::render(app, frame);
        }
        Screen::Settings => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::settings::render(app, frame);
        }
        Screen::ImportWizard => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::import_wizard::render(app, frame);
        }
        Screen::PhysicalDiskPicker => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::physical_disk_picker::render(app, frame);
        }
        Screen::DiskPassthrough => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::disk_passthrough::render(app, frame);
        }
        Screen::NetworkManager => {
            screens::main_menu::render(app, frame);
            render_dim_overlay(frame);
            screens::network_manager::render(app, frame);
        }
    }

    render_busy_overlay(app, frame);
}

/// Handle key input
fn handle_key(app: &mut App, key: KeyEvent) -> Result<()> {
    // Global quit with Ctrl+C
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.should_quit = true;
        return Ok(());
    }

    // Global quit with q/Q (except in text input modes where q might be typed)
    if (key.code == KeyCode::Char('q') || key.code == KeyCode::Char('Q'))
        && !matches!(
            app.screen,
            Screen::Search
                | Screen::TextInput(_)
                | Screen::RawScript
                | Screen::EditNotes
                | Screen::CreateWizard
                | Screen::CreateWizardCustomOs
                | Screen::NetworkSettings
                | Screen::ImportWizard
        )
        && !(matches!(app.screen, Screen::Settings) && app.settings_editing)
        // The Networks create/edit form has text fields (name, subnet, ...).
        && !(matches!(app.screen, Screen::NetworkManager) && app.vnet_editor.is_some())
    {
        app.should_quit = true;
        return Ok(());
    }

    match &app.screen {
        Screen::MainMenu => handle_main_menu(app, key)?,
        Screen::Management => handle_management(app, key)?,
        Screen::Configuration => handle_configuration(app, key)?,
        Screen::RawScript => handle_raw_script(app, key)?,
        Screen::EditNotes => handle_edit_notes(app, key)?,
        Screen::DetailedInfo => handle_detailed_info(app, key)?,
        Screen::Snapshots => handle_snapshots(app, key)?,
        Screen::BootOptions => handle_boot_options(app, key)?,
        Screen::DisplayOptions => handle_display_options(app, key)?,
        Screen::UsbDevices => handle_usb_devices(app, key)?,
        Screen::PciPassthrough => screens::pci_passthrough::handle_key(app, key)?,
        Screen::SharedFolders => screens::shared_folders::handle_key(app, key)?,
        Screen::SingleGpuSetup => screens::single_gpu_setup::handle_key(app, key)?,
        Screen::SingleGpuInstructions => handle_single_gpu_instructions(app, key)?,
        Screen::MultiGpuSetup => screens::multi_gpu_setup::handle_input(app, key)?,
        Screen::Confirm(action) => handle_confirm(app, action.clone(), key)?,
        Screen::Help => handle_help(app, key)?,
        Screen::Search => handle_search(app, key)?,
        Screen::FileBrowser => handle_file_browser(app, key)?,
        Screen::TextInput(context) => handle_text_input(app, context.clone(), key)?,
        Screen::ResizeDiskPicker { .. } => handle_resize_disk_picker(app, key)?,
        Screen::ErrorDialog => handle_error_dialog(app, key)?,
        Screen::CreateWizard => screens::create_wizard::handle_key(app, key)?,
        Screen::PhysicalDiskPicker => screens::physical_disk_picker::handle_key(app, key)?,
        Screen::DiskPassthrough => screens::disk_passthrough::handle_key(app, key)?,
        Screen::NetworkManager => screens::network_manager::handle_key(app, key)?,
        Screen::CreateWizardCustomOs => screens::create_wizard::handle_custom_os_key(app, key)?,
        Screen::CreateWizardDownload => screens::create_wizard::handle_download_key(app, key)?,
        Screen::NetworkSettings => screens::network_settings::handle_key(app, key)?,
        Screen::Settings => {
            screens::settings::handle_input(app, key)?;
        }
        Screen::ImportWizard => screens::import_wizard::handle_key(app, key)?,
    }

    Ok(())
}

fn handle_main_menu(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => app.select_next(),
        KeyCode::Char('k') | KeyCode::Up => app.select_prev(),
        KeyCode::PageDown => {
            app.info_scroll = app.info_scroll.saturating_add(5);
        }
        KeyCode::PageUp => {
            app.info_scroll = app.info_scroll.saturating_sub(5);
        }
        KeyCode::Enter => {
            if app.selected_vm().is_some() {
                // A plain launch: drop any boot mode left over from a
                // cancelled Boot Options launch or the wizard's install boot.
                app.boot_mode = BootMode::Normal;
                if app.config.confirm_before_launch {
                    app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                } else {
                    // Launch directly without confirmation
                    execute_confirm_action(app, ConfirmAction::LaunchVm)?;
                }
            }
        }
        KeyCode::Char('m') | KeyCode::Char('M') => {
            if app.selected_vm().is_some() {
                app.push_screen(Screen::Management);
            }
        }
        KeyCode::Char('/') => {
            app.input_mode = InputMode::Editing;
            app.push_screen(Screen::Search);
        }
        KeyCode::Char('?') => app.push_screen(Screen::Help),
        KeyCode::Char('c') | KeyCode::Char('C') => {
            app.start_create_wizard();
        }
        KeyCode::Char('i') | KeyCode::Char('I') => {
            app.start_import_wizard();
        }
        KeyCode::Char('s') | KeyCode::Char('S') => {
            app.push_screen(Screen::Settings);
        }
        KeyCode::Char('n') | KeyCode::Char('N') => {
            app.open_network_manager();
        }
        KeyCode::Char('x') | KeyCode::Char('X') => {
            if let Some(vm) = app.selected_vm().cloned() {
                if app.selected_vm_pid().is_some() {
                    if let Some(sent_at) = app.stopping_vms.get(&vm.id) {
                        if sent_at.elapsed() > Duration::from_secs(10) {
                            app.push_screen(Screen::Confirm(ConfirmAction::ForceStopVm));
                        } else {
                            app.set_status(format!(
                                "Waiting for {} to shut down... (press x again after 10s to force)",
                                vm.display_name()
                            ));
                        }
                    } else {
                        app.push_screen(Screen::Confirm(ConfirmAction::StopVm));
                    }
                } else {
                    app.set_status("VM is not running");
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_management(app: &mut App, key: KeyEvent) -> Result<()> {
    use screens::management::{get_menu_items, menu_item_count, MenuAction};

    let item_count = menu_item_count(app);

    match key.code {
        KeyCode::Esc => app.pop_screen(),
        KeyCode::Char('j') | KeyCode::Down => app.menu_next(item_count),
        KeyCode::Char('k') | KeyCode::Up => app.menu_prev(),
        KeyCode::Enter
        | KeyCode::Char('1')
        | KeyCode::Char('2')
        | KeyCode::Char('3')
        | KeyCode::Char('4')
        | KeyCode::Char('5')
        | KeyCode::Char('6')
        | KeyCode::Char('7')
        | KeyCode::Char('8')
        | KeyCode::Char('9') => {
            // Map number keys to menu index
            let selected_idx = match key.code {
                KeyCode::Char('1') => 0,
                KeyCode::Char('2') => 1,
                KeyCode::Char('3') => 2,
                KeyCode::Char('4') => 3,
                KeyCode::Char('5') => 4,
                KeyCode::Char('6') => 5,
                KeyCode::Char('7') => 6,
                KeyCode::Char('8') => 7,
                KeyCode::Char('9') => 8,
                _ => app.selected_menu_item,
            };

            // Get the menu items and find the action
            if let Some(vm) = app.selected_vm() {
                let menu_items = get_menu_items(vm, &app.config);
                if let Some(item) = menu_items.get(selected_idx) {
                    match item.action {
                        MenuAction::StopVm => {
                            if let Some(vm) = app.selected_vm().cloned() {
                                if app.selected_vm_pid().is_some() {
                                    if let Some(sent_at) = app.stopping_vms.get(&vm.id) {
                                        if sent_at.elapsed() > Duration::from_secs(10) {
                                            app.push_screen(Screen::Confirm(
                                                ConfirmAction::ForceStopVm,
                                            ));
                                        } else {
                                            app.set_status(format!(
                                                "Waiting for {} to shut down...",
                                                vm.display_name()
                                            ));
                                        }
                                    } else {
                                        app.push_screen(Screen::Confirm(ConfirmAction::StopVm));
                                    }
                                } else {
                                    app.set_status("VM is not running");
                                }
                            }
                        }
                        MenuAction::BootOptions => {
                            app.selected_menu_item = 0;
                            app.push_screen(Screen::BootOptions);
                        }
                        MenuAction::Snapshots => {
                            app.load_snapshots()?;
                            app.push_screen(Screen::Snapshots);
                        }
                        MenuAction::UsbPassthrough => {
                            app.load_usb_devices()?;
                            // Load saved USB passthrough config and pre-select matching devices
                            if let Some(vm) = app.selected_vm() {
                                let saved = crate::vm::load_usb_passthrough(vm);
                                app.selected_usb_devices.clear();
                                app.usb_bootindexes = saved
                                    .iter()
                                    .filter_map(|d| {
                                        d.bootindex.map(|b| ((d.vendor_id, d.product_id), b))
                                    })
                                    .collect();
                                for saved_dev in &saved {
                                    // Find matching device by vendor/product ID
                                    for (i, dev) in app.usb_devices.iter().enumerate() {
                                        if dev.vendor_id == saved_dev.vendor_id
                                            && dev.product_id == saved_dev.product_id
                                        {
                                            app.selected_usb_devices.push(i);
                                            break;
                                        }
                                    }
                                }
                            }
                            app.snapshot_usb_baseline();
                            app.selected_menu_item = 0;
                            app.push_screen(Screen::UsbDevices);
                        }
                        MenuAction::PciPassthrough => {
                            app.load_pci_devices()?;
                            // restore_pci_selections snapshots the baseline
                            // itself (before sibling auto-add) so auto-added
                            // devices count as unsaved changes (#52).
                            let auto_added = app.restore_pci_selections();
                            app.selected_menu_item =
                                screens::pci_passthrough::first_relevant_index(app);
                            app.push_screen(Screen::PciPassthrough);
                            if auto_added > 0 {
                                app.set_status(format!(
                                    "Auto-included {} IOMMU group sibling{} from saved selection",
                                    auto_added,
                                    if auto_added == 1 { "" } else { "s" }
                                ));
                            }
                        }
                        MenuAction::DiskPassthrough => {
                            app.load_disk_passthrough();
                            app.snapshot_disk_passthrough_baseline();
                            app.selected_menu_item = 0;
                            app.push_screen(Screen::DiskPassthrough);
                        }
                        MenuAction::SharedFolders => {
                            app.load_shared_folders();
                            app.snapshot_shared_folders_baseline();
                            app.selected_menu_item = 0;
                            app.push_screen(Screen::SharedFolders);
                        }
                        MenuAction::NetworkSettings => {
                            // Managed networks appear in the bridge picker (#53)
                            app.reload_vnet_networks();
                            // Initialize network settings state from current VM config
                            if let Some(vm) = app.selected_vm() {
                                let net = vm.config.network.as_ref();
                                let model = net
                                    .map(|n| n.model.clone())
                                    .unwrap_or_else(|| "e1000".to_string());
                                let (backend, bridge_name) = net
                                    .map(|n| match &n.backend {
                                        crate::vm::qemu_config::NetworkBackend::User => {
                                            ("user".to_string(), None)
                                        }
                                        crate::vm::qemu_config::NetworkBackend::Passt => {
                                            ("passt".to_string(), None)
                                        }
                                        crate::vm::qemu_config::NetworkBackend::Bridge(name) => {
                                            ("bridge".to_string(), Some(name.clone()))
                                        }
                                        crate::vm::qemu_config::NetworkBackend::None => {
                                            ("none".to_string(), None)
                                        }
                                    })
                                    .unwrap_or_else(|| ("user".to_string(), None));
                                let port_forwards =
                                    net.map(|n| n.port_forwards.clone()).unwrap_or_default();
                                let mac_address = net.and_then(|n| n.mac_address.clone());

                                let mut state = crate::app::NetworkSettingsState {
                                    model,
                                    backend,
                                    bridge_name,
                                    port_forwards,
                                    mac_address: mac_address.clone(),
                                    mac_edit_buffer: mac_address.unwrap_or_default(),
                                    editing_mac: false,
                                    selected_field: 0,
                                    editing_port_forwards: false,
                                    pf_selected: 0,
                                    adding_pf: None,
                                    saved: None,
                                    confirm_discard: false,
                                };
                                state.saved = Some(state.snapshot());
                                app.network_settings_state = Some(state);
                                app.push_screen(Screen::NetworkSettings);
                            }
                        }
                        MenuAction::MultiGpuPassthrough => {
                            app.load_pci_devices()?;
                            app.restore_pci_selections();
                            app.push_screen(Screen::MultiGpuSetup);
                        }
                        MenuAction::SingleGpuPassthrough => {
                            // Load PCI devices and initialize single GPU config
                            app.load_pci_devices()?;
                            screens::single_gpu_setup::init_single_gpu_config(app);
                            app.single_gpu_selected_field = 0;
                            app.push_screen(Screen::SingleGpuSetup);
                        }
                        MenuAction::Graphics(change) => {
                            if let Some(vm) = app.selected_vm() {
                                let displays = app
                                    .display_capabilities
                                    .get(vm.config.emulator.command())
                                    .map(Vec::as_slice);
                                match update_graphics(&vm.launch_script, change, displays) {
                                    Ok(message) => {
                                        app.reload_selected_vm_script();
                                        app.set_status(message);
                                    }
                                    Err(e) => app.set_status(format!("Graphics unchanged: {e}")),
                                }
                            }
                        }
                        MenuAction::ChangeDisplay => {
                            app.selected_menu_item = 0;
                            app.push_screen(Screen::DisplayOptions);
                        }
                        MenuAction::EditNotes => {
                            app.load_notes_into_editor();
                            app.push_screen(Screen::EditNotes);
                        }
                        MenuAction::RenameVm => {
                            if let Some(vm) = app.selected_vm() {
                                app.text_input_buffer = vm.display_name();
                            }
                            app.push_screen(Screen::TextInput(TextInputContext::RenameVm));
                        }
                        MenuAction::ResizeStorage => {
                            match begin_resize_workflow(
                                app.selected_vm(),
                                app.selected_vm_pid().is_some(),
                                crate::commands::qemu_img::disk_image_info,
                            ) {
                                Ok(screen) => open_resize_screen(app, screen),
                                Err(message) => app.set_status(message),
                            }
                        }
                        MenuAction::ResetVm => {
                            app.push_screen(Screen::Confirm(ConfirmAction::ResetVm));
                        }
                        MenuAction::DeleteVm => {
                            app.push_screen(Screen::Confirm(ConfirmAction::DeleteVm));
                        }
                        MenuAction::EditRawConfig => {
                            app.load_script_into_editor();
                            app.push_screen(Screen::RawScript);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn open_resize_screen(app: &mut App, screen: Screen) {
    if matches!(
        screen,
        Screen::TextInput(TextInputContext::ResizeVmDisk { .. })
    ) {
        app.text_input_buffer.clear();
    }
    app.push_screen(screen);
}

fn handle_resize_disk_picker(app: &mut App, key: KeyEvent) -> Result<()> {
    let vm_id = match &app.screen {
        Screen::ResizeDiskPicker { vm_id, .. } => Some(vm_id.as_str()),
        _ => None,
    };
    let is_running = vm_id.is_some_and(|vm_id| app.running_vms.contains_key(vm_id));
    match resize_picker_outcome(
        &app.screen,
        key.code,
        is_running,
        crate::commands::qemu_img::disk_image_info,
    ) {
        ResizePickerOutcome::NoChange => {}
        ResizePickerOutcome::Cancel => app.pop_screen(),
        ResizePickerOutcome::Select(new_selected) => {
            if let Screen::ResizeDiskPicker { selected, .. } = &mut app.screen {
                *selected = new_selected;
            }
        }
        ResizePickerOutcome::OpenSizeDialog(screen) => {
            app.pop_screen();
            open_resize_screen(app, screen);
        }
        ResizePickerOutcome::Error(message) => app.set_status(message),
    }
    Ok(())
}

fn handle_configuration(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc => app.pop_screen(),
        KeyCode::Char('r') | KeyCode::Char('R') => {
            app.push_screen(Screen::RawScript);
        }
        _ => {}
    }
    Ok(())
}

/// Byte offset of the `col`th character of `s` (its length when `col` is at
/// or past the end).
///
/// The script and notes editors keep the cursor column and horizontal scroll
/// as *character* counts. Using them directly as byte offsets panicked on
/// any non-ASCII text — including the em-dashes in the PCI passthrough
/// section vm-curator itself writes into launch.sh.
pub(crate) fn char_to_byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

fn handle_raw_script(app: &mut App, key: KeyEvent) -> Result<()> {
    let total_lines = app.script_editor_lines.len();

    match (key.code, key.modifiers) {
        // Save with Ctrl+S
        (KeyCode::Char('s'), m) if m.contains(KeyModifiers::CONTROL) => {
            match app.save_script_from_editor() {
                Ok(()) => app.set_status("Script saved successfully"),
                Err(e) => app.set_status(format!("Error saving script: {}", e)),
            }
        }

        // Cancel/Exit with Esc
        (KeyCode::Esc, _) => {
            if app.script_editor_modified {
                // Show confirmation if modified
                app.push_screen(Screen::Confirm(ConfirmAction::DiscardScriptChanges));
            } else {
                app.raw_script_scroll = 0;
                app.script_editor_lines.clear();
                app.pop_screen();
            }
        }

        // Navigation
        (KeyCode::Up, _) => {
            if app.script_editor_cursor.0 > 0 {
                app.script_editor_cursor.0 -= 1;
                // Adjust column if new line is shorter
                let line_len = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
                if app.script_editor_cursor.1 > line_len {
                    app.script_editor_cursor.1 = line_len;
                }
                // Scroll up if cursor goes above visible area
                if app.script_editor_cursor.0 < app.raw_script_scroll as usize {
                    app.raw_script_scroll = app.script_editor_cursor.0 as u16;
                }
            }
        }
        (KeyCode::Down, _) => {
            if app.script_editor_cursor.0 < total_lines.saturating_sub(1) {
                app.script_editor_cursor.0 += 1;
                // Adjust column if new line is shorter
                let line_len = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
                if app.script_editor_cursor.1 > line_len {
                    app.script_editor_cursor.1 = line_len;
                }
                // Scroll down if needed (assuming ~35 visible lines)
                let visible_height = 35usize;
                if app.script_editor_cursor.0 >= app.raw_script_scroll as usize + visible_height {
                    app.raw_script_scroll =
                        (app.script_editor_cursor.0 - visible_height + 1) as u16;
                }
            }
        }
        (KeyCode::Left, _) => {
            if app.script_editor_cursor.1 > 0 {
                app.script_editor_cursor.1 -= 1;
            } else if app.script_editor_cursor.0 > 0 {
                // Move to end of previous line
                app.script_editor_cursor.0 -= 1;
                app.script_editor_cursor.1 = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
            }
            // Adjust horizontal scroll
            if app.script_editor_cursor.1 < app.script_editor_h_scroll {
                app.script_editor_h_scroll = app.script_editor_cursor.1;
            }
        }
        (KeyCode::Right, _) => {
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 < line_len {
                app.script_editor_cursor.1 += 1;
            } else if app.script_editor_cursor.0 < total_lines.saturating_sub(1) {
                // Move to start of next line
                app.script_editor_cursor.0 += 1;
                app.script_editor_cursor.1 = 0;
            }
            // Adjust horizontal scroll (assuming ~80 visible columns)
            let visible_width = 80usize;
            if app.script_editor_cursor.1 >= app.script_editor_h_scroll + visible_width {
                app.script_editor_h_scroll = app.script_editor_cursor.1 - visible_width + 1;
            }
        }
        (KeyCode::Home, _) => {
            app.script_editor_cursor.1 = 0;
            app.script_editor_h_scroll = 0;
        }
        (KeyCode::End, _) => {
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            app.script_editor_cursor.1 = line_len;
        }
        (KeyCode::PageUp, _) => {
            let jump = 20;
            app.script_editor_cursor.0 = app.script_editor_cursor.0.saturating_sub(jump);
            app.raw_script_scroll = app.raw_script_scroll.saturating_sub(jump as u16);
            // Adjust column
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 > line_len {
                app.script_editor_cursor.1 = line_len;
            }
        }
        (KeyCode::PageDown, _) => {
            let jump = 20;
            app.script_editor_cursor.0 =
                (app.script_editor_cursor.0 + jump).min(total_lines.saturating_sub(1));
            app.raw_script_scroll =
                (app.raw_script_scroll + jump as u16).min(total_lines.saturating_sub(1) as u16);
            // Adjust column
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 > line_len {
                app.script_editor_cursor.1 = line_len;
            }
        }

        // Editing - Enter (new line)
        (KeyCode::Enter, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                let remainder = line[at..].to_string();
                line.truncate(at);
                app.script_editor_lines.insert(line_idx + 1, remainder);
                app.script_editor_cursor = (line_idx + 1, 0);
                app.script_editor_modified = true;
            }
        }

        // Editing - Backspace
        (KeyCode::Backspace, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if col > 0 {
                if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                    let at = char_to_byte(line, col - 1);
                    line.remove(at);
                    app.script_editor_cursor.1 -= 1;
                    app.script_editor_modified = true;
                }
            } else if line_idx > 0 {
                // Join with previous line
                let current_line = app.script_editor_lines.remove(line_idx);
                if let Some(prev_line) = app.script_editor_lines.get_mut(line_idx - 1) {
                    let prev_len = prev_line.chars().count();
                    prev_line.push_str(&current_line);
                    app.script_editor_cursor = (line_idx - 1, prev_len);
                    app.script_editor_modified = true;
                }
            }
        }

        // Editing - Delete
        (KeyCode::Delete, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                if col < line.chars().count() {
                    let at = char_to_byte(line, col);
                    line.remove(at);
                    app.script_editor_modified = true;
                } else if line_idx < total_lines - 1 {
                    // Join with next line
                    let next_line = app.script_editor_lines.remove(line_idx + 1);
                    app.script_editor_lines
                        .get_mut(line_idx)
                        .unwrap()
                        .push_str(&next_line);
                    app.script_editor_modified = true;
                }
            }
        }

        // Editing - Tab (insert 4 spaces)
        (KeyCode::Tab, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                line.insert_str(at, "    ");
                app.script_editor_cursor.1 += 4;
                app.script_editor_modified = true;
            }
        }

        // Typing characters
        (KeyCode::Char(c), m) if !m.contains(KeyModifiers::CONTROL) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                line.insert(at, c);
                app.script_editor_cursor.1 += 1;
                app.script_editor_modified = true;
            }
        }

        _ => {}
    }
    Ok(())
}

fn handle_edit_notes(app: &mut App, key: KeyEvent) -> Result<()> {
    let total_lines = app.script_editor_lines.len();

    match (key.code, key.modifiers) {
        // Save with Ctrl+S
        (KeyCode::Char('s'), m) if m.contains(KeyModifiers::CONTROL) => {
            match app.save_notes_from_editor() {
                Ok(()) => app.set_status("Notes saved"),
                Err(e) => app.set_status(format!("Error saving notes: {}", e)),
            }
        }

        // Cancel/Exit with Esc
        (KeyCode::Esc, _) => {
            if app.script_editor_modified {
                app.push_screen(Screen::Confirm(ConfirmAction::DiscardNotesChanges));
            } else {
                app.raw_script_scroll = 0;
                app.script_editor_lines.clear();
                app.pop_screen();
            }
        }

        // Navigation
        (KeyCode::Up, _) => {
            if app.script_editor_cursor.0 > 0 {
                app.script_editor_cursor.0 -= 1;
                let line_len = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
                if app.script_editor_cursor.1 > line_len {
                    app.script_editor_cursor.1 = line_len;
                }
                if app.script_editor_cursor.0 < app.raw_script_scroll as usize {
                    app.raw_script_scroll = app.script_editor_cursor.0 as u16;
                }
            }
        }
        (KeyCode::Down, _) => {
            if app.script_editor_cursor.0 < total_lines.saturating_sub(1) {
                app.script_editor_cursor.0 += 1;
                let line_len = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
                if app.script_editor_cursor.1 > line_len {
                    app.script_editor_cursor.1 = line_len;
                }
                let visible_height = 35usize;
                if app.script_editor_cursor.0 >= app.raw_script_scroll as usize + visible_height {
                    app.raw_script_scroll =
                        (app.script_editor_cursor.0 - visible_height + 1) as u16;
                }
            }
        }
        (KeyCode::Left, _) => {
            if app.script_editor_cursor.1 > 0 {
                app.script_editor_cursor.1 -= 1;
            } else if app.script_editor_cursor.0 > 0 {
                app.script_editor_cursor.0 -= 1;
                app.script_editor_cursor.1 = app
                    .script_editor_lines
                    .get(app.script_editor_cursor.0)
                    .map(|l| l.chars().count())
                    .unwrap_or(0);
            }
            if app.script_editor_cursor.1 < app.script_editor_h_scroll {
                app.script_editor_h_scroll = app.script_editor_cursor.1;
            }
        }
        (KeyCode::Right, _) => {
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 < line_len {
                app.script_editor_cursor.1 += 1;
            } else if app.script_editor_cursor.0 < total_lines.saturating_sub(1) {
                app.script_editor_cursor.0 += 1;
                app.script_editor_cursor.1 = 0;
            }
            let visible_width = 80usize;
            if app.script_editor_cursor.1 >= app.script_editor_h_scroll + visible_width {
                app.script_editor_h_scroll = app.script_editor_cursor.1 - visible_width + 1;
            }
        }
        (KeyCode::Home, _) => {
            app.script_editor_cursor.1 = 0;
            app.script_editor_h_scroll = 0;
        }
        (KeyCode::End, _) => {
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            app.script_editor_cursor.1 = line_len;
        }
        (KeyCode::PageUp, _) => {
            let jump = 20;
            app.script_editor_cursor.0 = app.script_editor_cursor.0.saturating_sub(jump);
            app.raw_script_scroll = app.raw_script_scroll.saturating_sub(jump as u16);
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 > line_len {
                app.script_editor_cursor.1 = line_len;
            }
        }
        (KeyCode::PageDown, _) => {
            let jump = 20;
            app.script_editor_cursor.0 =
                (app.script_editor_cursor.0 + jump).min(total_lines.saturating_sub(1));
            app.raw_script_scroll =
                (app.raw_script_scroll + jump as u16).min(total_lines.saturating_sub(1) as u16);
            let line_len = app
                .script_editor_lines
                .get(app.script_editor_cursor.0)
                .map(|l| l.chars().count())
                .unwrap_or(0);
            if app.script_editor_cursor.1 > line_len {
                app.script_editor_cursor.1 = line_len;
            }
        }

        // Editing - Enter (new line)
        (KeyCode::Enter, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                let remainder = line[at..].to_string();
                line.truncate(at);
                app.script_editor_lines.insert(line_idx + 1, remainder);
                app.script_editor_cursor = (line_idx + 1, 0);
                app.script_editor_modified = true;
            }
        }

        // Editing - Backspace
        (KeyCode::Backspace, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if col > 0 {
                if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                    let at = char_to_byte(line, col - 1);
                    line.remove(at);
                    app.script_editor_cursor.1 -= 1;
                    app.script_editor_modified = true;
                }
            } else if line_idx > 0 {
                let current_line = app.script_editor_lines.remove(line_idx);
                if let Some(prev_line) = app.script_editor_lines.get_mut(line_idx - 1) {
                    let prev_len = prev_line.chars().count();
                    prev_line.push_str(&current_line);
                    app.script_editor_cursor = (line_idx - 1, prev_len);
                    app.script_editor_modified = true;
                }
            }
        }

        // Editing - Delete
        (KeyCode::Delete, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                if col < line.chars().count() {
                    let at = char_to_byte(line, col);
                    line.remove(at);
                    app.script_editor_modified = true;
                } else if line_idx < total_lines - 1 {
                    let next_line = app.script_editor_lines.remove(line_idx + 1);
                    app.script_editor_lines
                        .get_mut(line_idx)
                        .unwrap()
                        .push_str(&next_line);
                    app.script_editor_modified = true;
                }
            }
        }

        // Editing - Tab (insert 4 spaces)
        (KeyCode::Tab, _) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                line.insert_str(at, "    ");
                app.script_editor_cursor.1 += 4;
                app.script_editor_modified = true;
            }
        }

        // Typing characters
        (KeyCode::Char(c), m) if !m.contains(KeyModifiers::CONTROL) => {
            let (line_idx, col) = app.script_editor_cursor;
            if let Some(line) = app.script_editor_lines.get_mut(line_idx) {
                let at = char_to_byte(line, col);
                line.insert(at, c);
                app.script_editor_cursor.1 += 1;
                app.script_editor_modified = true;
            }
        }

        _ => {}
    }
    Ok(())
}

fn handle_detailed_info(app: &mut App, key: KeyEvent) -> Result<()> {
    if key.code == KeyCode::Esc {
        app.pop_screen();
    }
    Ok(())
}

fn handle_snapshots(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc => {
            app.selected_menu_item = 0; // Reset for management menu
            app.pop_screen();
        }
        KeyCode::Char('j') | KeyCode::Down => {
            if app.selected_snapshot < app.snapshots.len().saturating_sub(1) {
                app.selected_snapshot += 1;
            }
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.selected_snapshot > 0 {
                app.selected_snapshot -= 1;
            }
        }
        KeyCode::Char('c') => {
            // Create snapshot - open text input for name
            if let Some(vm) = app.selected_vm() {
                // Warn if VM is running - snapshot operations on running VMs can cause corruption
                if app.running_vms.contains_key(&vm.id) {
                    app.set_status("Warning: VM is running. Snapshot may be inconsistent.");
                }
                // Pre-fill with timestamp-based suggestion
                app.text_input_buffer =
                    format!("snapshot-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
                app.push_screen(Screen::TextInput(TextInputContext::SnapshotName));
            }
        }
        KeyCode::Char('r') => {
            if let Some(snap) = app.snapshots.get(app.selected_snapshot) {
                app.push_screen(Screen::Confirm(ConfirmAction::RestoreSnapshot(
                    snap.name.clone(),
                )));
            }
        }
        KeyCode::Char('d') => {
            if let Some(snap) = app.snapshots.get(app.selected_snapshot) {
                app.push_screen(Screen::Confirm(ConfirmAction::DeleteSnapshot(
                    snap.name.clone(),
                )));
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_boot_options(app: &mut App, key: KeyEvent) -> Result<()> {
    use crate::app::FileBrowserMode;

    match key.code {
        KeyCode::Esc => app.pop_screen(),
        KeyCode::Char('j') | KeyCode::Down => app.menu_next(5),
        KeyCode::Char('k') | KeyCode::Up => app.menu_prev(),
        KeyCode::Enter
        | KeyCode::Char('1')
        | KeyCode::Char('2')
        | KeyCode::Char('3')
        | KeyCode::Char('4')
        | KeyCode::Char('5') => {
            let item = match key.code {
                KeyCode::Char('1') => 0,
                KeyCode::Char('2') => 1,
                KeyCode::Char('3') => 2,
                KeyCode::Char('4') => 3,
                KeyCode::Char('5') => 4,
                _ => app.selected_menu_item,
            };

            match item {
                0 => {
                    app.boot_mode = BootMode::Normal;
                    app.pop_screen();
                    app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                }
                1 => {
                    app.boot_mode = BootMode::Install;
                    app.pop_screen();
                    app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                }
                2 => {
                    // Open file browser for ISO selection
                    app.seed_iso_browser_dir();
                    app.load_file_browser(FileBrowserMode::Iso);
                    app.push_screen(Screen::FileBrowser);
                }
                3 => {
                    // Open file browser for recovery image (DMG) selection
                    app.load_file_browser(FileBrowserMode::RecoveryImage);
                    app.push_screen(Screen::FileBrowser);
                }
                4 => {
                    // Open file browser for floppy image selection
                    app.load_file_browser(FileBrowserMode::Floppy);
                    app.push_screen(Screen::FileBrowser);
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_display_options(app: &mut App, key: KeyEvent) -> Result<()> {
    let display_options = screens::management::get_display_options(app);
    let option_count = display_options.len();

    match key.code {
        KeyCode::Esc => {
            app.selected_menu_item = 3; // Reset to Change Display position in management menu
            app.pop_screen();
        }
        KeyCode::Char('j') | KeyCode::Down => app.menu_next(option_count),
        KeyCode::Char('k') | KeyCode::Up => app.menu_prev(),
        KeyCode::Enter
        | KeyCode::Char('1')
        | KeyCode::Char('2')
        | KeyCode::Char('3')
        | KeyCode::Char('4') => {
            let item = match key.code {
                KeyCode::Char('1') => 0,
                KeyCode::Char('2') => 1,
                KeyCode::Char('3') => 2,
                KeyCode::Char('4') => 3,
                _ => app.selected_menu_item,
            };

            if let Some((display_name, _)) = display_options.get(item) {
                let display_name = display_name.clone();
                // Update the display setting in launch.sh
                if let Some(vm) = app.selected_vm() {
                    match update_vm_display(&vm.launch_script, &display_name) {
                        Ok(()) => {
                            // For spice-app, surface the two things the user still
                            // needs: a viewer on the host and spice-vdagent in the guest
                            // (clipboard channel is now added to launch.sh automatically).
                            if display_name.contains("spice") {
                                if crate::commands::qemu_system::is_spice_viewer_available() {
                                    app.set_status(format!("Display changed to {}. Clipboard sharing enabled — install & start spice-vdagent in the guest, then reboot it.", display_name));
                                } else {
                                    app.set_status(format!("Display changed to {}. Warning: virt-viewer/remote-viewer not found! For clipboard, also run spice-vdagent in the guest.", display_name));
                                }
                            } else {
                                app.set_status(format!("Display changed to {}", display_name));
                            }
                            // Reload the script to reflect changes
                            app.reload_selected_vm_script();
                        }
                        Err(e) => {
                            app.set_status(format!("Failed to change display: {}", e));
                        }
                    }
                }
                app.selected_menu_item = 3;
                app.pop_screen();
            }
        }
        _ => {}
    }
    Ok(())
}

/// Parse the complete candidate without executing VM commands before writing it.
fn save_graphics_script(path: &std::path::Path, script: &str) -> Result<()> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut bash = Command::new("bash")
        .env_remove("BASH_ENV")
        .arg("-n")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let written = bash.stdin.take().unwrap().write_all(script.as_bytes());
    let result = bash.wait_with_output()?;
    anyhow::ensure!(
        result.status.success(),
        "Invalid launch script: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    written?;
    std::fs::write(path, script)?;
    Ok(())
}

fn update_graphics(
    path: &std::path::Path,
    change: crate::vm::graphics::Change,
    detected: Option<&[String]>,
) -> Result<String> {
    let script = std::fs::read_to_string(path)?;
    let (updated, graphics) = match detected {
        Some(displays) => crate::vm::graphics::edit_with_displays(&script, change, Some(displays)),
        None => crate::vm::graphics::edit(&script, change),
    }?;
    save_graphics_script(path, &updated)?;
    Ok(if graphics.enabled() {
        format!("Next boot: {}", graphics.device())
    } else {
        "OpenGL disabled for the next boot".into()
    })
}

/// Update the display setting in a VM's launch script
fn update_vm_display(script_path: &std::path::Path, new_display: &str) -> Result<()> {
    let content = std::fs::read_to_string(script_path)?;

    let new_content = crate::vm::graphics::change_display(&content, new_display)?;

    // Add the SPICE guest-agent channel (clipboard sharing) when switching to
    // spice-app; remove it when switching away. Keeps copy/paste working without
    // any extra UI (still requires spice-vdagent running in the guest).
    let new_content =
        crate::vm::create::set_spice_agent_args(&new_content, new_display == "spice-app");

    save_graphics_script(script_path, &new_content)
}

/// Persist the current USB device selection to the VM's launch.sh, then set a
/// status message. Shared by the `s` key and the unsaved-changes prompt.
fn save_usb_passthrough_config(app: &mut App) {
    let save_result = if let Some(vm) = app.selected_vm() {
        let devices: Vec<crate::vm::UsbPassthrough> = app
            .selected_usb_devices
            .iter()
            .filter_map(|&i| app.usb_devices.get(i))
            .map(|d| crate::vm::UsbPassthrough {
                vendor_id: d.vendor_id,
                product_id: d.product_id,
                usb_version: d.usb_version,
                bootindex: app
                    .usb_bootindexes
                    .get(&(d.vendor_id, d.product_id))
                    .copied(),
            })
            .collect();

        let result = crate::vm::save_usb_passthrough(vm, &devices);
        Some((result, devices.len()))
    } else {
        None
    };

    if let Some((result, count)) = save_result {
        match result {
            Ok(()) => {
                // Reload the script so changes are visible in raw script viewer
                app.reload_selected_vm_script();

                let mut status_msg = if count > 0 {
                    format!("Saved {} USB device(s) to launch.sh", count)
                } else {
                    "Cleared USB passthrough from launch.sh".to_string()
                };

                // Regenerate single-GPU scripts if they exist
                // USB devices are important for single-GPU since there's no graphical session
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
                app.snapshot_usb_baseline();
            }
            Err(e) => {
                app.set_status(format!("Error saving USB config: {}", e));
            }
        }
    }
}

fn handle_usb_devices(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc => {
            if app.usb_selection_dirty() {
                app.push_screen(Screen::Confirm(ConfirmAction::UnsavedChanges(
                    UnsavedKind::Usb,
                )));
            } else {
                app.selected_menu_item = 2; // Reset to USB Passthrough position in management menu
                app.pop_screen();
            }
        }
        KeyCode::Char('j') | KeyCode::Down => {
            app.selected_menu_item =
                (app.selected_menu_item + 1).min(app.usb_devices.len().saturating_sub(1));
        }
        KeyCode::Char('k') | KeyCode::Up => {
            if app.selected_menu_item > 0 {
                app.selected_menu_item -= 1;
            }
        }
        KeyCode::Char(' ') => {
            // Space is the sole toggle; Enter saves (see below) so pressing
            // Enter to "confirm" a selection no longer toggles it back off (#52).
            app.toggle_usb_device(app.selected_menu_item);
        }
        KeyCode::Char('b') | KeyCode::Char('B') => {
            // Cycle firmware boot priority for the highlighted selected device:
            // None -> 0 -> 1 -> 2 -> 3 -> None
            if let Some(dev) = app.usb_devices.get(app.selected_menu_item) {
                let key = (dev.vendor_id, dev.product_id);
                if !app.selected_usb_devices.contains(&app.selected_menu_item) {
                    app.set_status("Select the device first (Space), then set boot index");
                } else {
                    match app.usb_bootindexes.get(&key).copied() {
                        None => {
                            app.usb_bootindexes.insert(key, 0);
                        }
                        Some(n) if n < 3 => {
                            app.usb_bootindexes.insert(key, n + 1);
                        }
                        Some(_) => {
                            app.usb_bootindexes.remove(&key);
                        }
                    }
                }
            }
        }
        KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Enter => {
            save_usb_passthrough_config(app);
        }
        KeyCode::Char('u') | KeyCode::Char('U') => {
            // Install udev rules for selected USB devices
            if app.selected_usb_devices.is_empty() {
                app.set_status("Select USB devices first, then press 'u' to install permissions");
            } else {
                let selected_devices: Vec<_> = app
                    .selected_usb_devices
                    .iter()
                    .filter_map(|&i| app.usb_devices.get(i).cloned())
                    .collect();

                app.set_status("Installing udev rules (you may be prompted for your password)...");

                // We need to drop the terminal temporarily for the password prompt
                // The install function will handle elevation
                match crate::hardware::install_udev_rules(&selected_devices) {
                    crate::hardware::UdevInstallResult::Success => {
                        app.set_status(
                            "USB permissions installed! Devices should now work without sudo.",
                        );
                    }
                    crate::hardware::UdevInstallResult::NeedsReboot => {
                        app.set_status("Rules installed. Please unplug/replug devices or reboot.");
                    }
                    crate::hardware::UdevInstallResult::PermissionDenied => {
                        app.set_status("Permission denied. Authentication cancelled or failed.");
                    }
                    crate::hardware::UdevInstallResult::Error(e) => {
                        app.set_status(format!("Error installing rules: {}", e));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn handle_confirm(app: &mut App, action: ConfirmAction, key: KeyEvent) -> Result<()> {
    // Three-way unsaved-changes prompt: Save / Discard / Cancel.
    if let ConfirmAction::UnsavedChanges(kind) = action {
        match key.code {
            KeyCode::Char('s') | KeyCode::Char('S') | KeyCode::Enter => {
                confirm_save_and_exit(app, kind);
            }
            KeyCode::Char('d') | KeyCode::Char('D') => {
                app.pop_screen(); // close the confirm dialog
                exit_management_screen(app, kind); // discard and leave the screen
            }
            KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('C') => {
                app.pop_screen(); // cancel: close dialog, stay on the screen
            }
            _ => {}
        }
        return Ok(());
    }

    // Destructive physical-disk confirmation: require an explicit 'y' — Enter
    // must not confirm, so a double-press can't hand a host disk to a guest.
    if action == ConfirmAction::UsePhysicalDisk {
        match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Enter => app.pop_screen(),
            KeyCode::Char('y') => screens::physical_disk_picker::apply_confirmed_selection(app),
            _ => {}
        }
        return Ok(());
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('n') => app.pop_screen(),
        KeyCode::Char('y') | KeyCode::Enter => {
            execute_confirm_action(app, action)?;
        }
        _ => {}
    }
    Ok(())
}

/// Save the pending selection for `kind`, then leave the management screen.
fn confirm_save_and_exit(app: &mut App, kind: UnsavedKind) {
    match kind {
        UnsavedKind::Usb => save_usb_passthrough_config(app),
        UnsavedKind::Pci => screens::pci_passthrough::save_selection_and_report(app),
        UnsavedKind::SharedFolders => screens::shared_folders::save_selection_and_report(app),
        UnsavedKind::DiskPassthrough => screens::disk_passthrough::save_selection_and_report(app),
    }

    let save_failed = match kind {
        UnsavedKind::Usb => app.usb_selection_dirty(),
        UnsavedKind::Pci => app.pci_selection_dirty(),
        UnsavedKind::SharedFolders => app.shared_folders_dirty(),
        UnsavedKind::DiskPassthrough => app.disk_passthrough_dirty(),
    };

    app.pop_screen(); // close the confirm dialog
    if !save_failed {
        exit_management_screen(app, kind);
    }
}

/// Pop a management screen, restoring the parent menu cursor the same way each
/// screen's own Esc handler does.
fn exit_management_screen(app: &mut App, kind: UnsavedKind) {
    match kind {
        UnsavedKind::Usb => app.selected_menu_item = 2,
        UnsavedKind::Pci => app.selected_menu_item = 0,
        UnsavedKind::SharedFolders | UnsavedKind::DiskPassthrough => {}
    }
    app.pop_screen();
}

fn handle_help(app: &mut App, _key: KeyEvent) -> Result<()> {
    // Any key closes help
    app.pop_screen();
    Ok(())
}

fn handle_search(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc => {
            app.input_mode = InputMode::Normal;
            app.search_query.clear();
            app.update_filter();
            app.pop_screen();
        }
        KeyCode::Enter => {
            app.input_mode = InputMode::Normal;
            app.pop_screen();
        }
        KeyCode::Backspace => {
            app.search_query.pop();
            app.update_filter();
        }
        KeyCode::Char(c) => {
            app.search_query.push(c);
            app.update_filter();
        }
        _ => {}
    }
    Ok(())
}

fn render_detailed_info(app: &App, frame: &mut Frame) {
    use crate::ui::widgets::DetailedInfoWidget;

    let area = frame.area();
    let dialog_width = 60.min(area.width.saturating_sub(4));
    let dialog_height = 20.min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(ratatui::widgets::Clear, dialog_area);

    let vm_name = app
        .selected_vm()
        .map(|vm| vm.display_name())
        .unwrap_or_else(|| "Unknown".to_string());

    let os_info = app.selected_vm_info();

    DetailedInfoWidget {
        os_info: os_info.as_ref(),
        vm_name: &vm_name,
    }
    .render(dialog_area, frame.buffer_mut());
}

fn render_confirm(app: &App, action: &ConfirmAction, frame: &mut Frame) {
    use crate::ui::widgets::ConfirmDialog;

    let (title, message) = match action {
        ConfirmAction::LaunchVm => {
            let name = app
                .selected_vm()
                .map(|vm| vm.display_name())
                .unwrap_or_else(|| "VM".to_string());
            ("Launch VM", format!("Launch {}?", name))
        }
        ConfirmAction::ResetVm => (
            "Reset VM",
            "This will reset the VM to its initial state. All changes will be lost. Continue?"
                .to_string(),
        ),
        ConfirmAction::DeleteVm => {
            let name = app
                .selected_vm()
                .map(|vm| vm.display_name())
                .unwrap_or_else(|| "VM".to_string());
            (
                "Delete VM",
                format!("Delete {}? This will move the VM to trash.", name),
            )
        }
        ConfirmAction::RestoreSnapshot(name) => (
            "Restore Snapshot",
            format!("Restore snapshot '{}'? Current state will be lost.", name),
        ),
        ConfirmAction::DeleteSnapshot(name) => (
            "Delete Snapshot",
            format!("Delete snapshot '{}'? This cannot be undone.", name),
        ),
        ConfirmAction::DiscardScriptChanges | ConfirmAction::DiscardNotesChanges => (
            "Discard Changes",
            "You have unsaved changes. Discard them?".to_string(),
        ),
        ConfirmAction::StopVm => {
            let name = app
                .selected_vm()
                .map(|vm| vm.display_name())
                .unwrap_or_else(|| "VM".to_string());
            ("Stop VM", format!("Stop {}?", name))
        }
        ConfirmAction::ForceStopVm => {
            let name = app
                .selected_vm()
                .map(|vm| vm.display_name())
                .unwrap_or_else(|| "VM".to_string());
            (
                "Force Stop VM",
                format!("Force stop {}? This may cause data loss.", name),
            )
        }
        ConfirmAction::DeleteNetwork => {
            let name = app
                .vnet_networks
                .get(app.vnet_selected)
                .map(|n| n.describe())
                .unwrap_or_else(|| "network".to_string());
            (
                "Delete Network",
                format!(
                    "Delete {}? Its definition and scripts are removed; \
                     the host is not touched (the network is already stopped).",
                    name
                ),
            )
        }
        ConfirmAction::UsePhysicalDisk => {
            let message = screens::physical_disk_picker::confirm_message(app);
            let mut dialog =
                ConfirmDialog::new("⚠ DESTRUCTIVE: Pass Through Physical Disk", &message);
            dialog.confirm_label = "Yes, use this disk (y)";
            dialog.cancel_label = "Cancel (Esc)";
            dialog.width = 72;
            dialog.height = 14;
            dialog.render(frame.area(), frame.buffer_mut());
            return;
        }
        ConfirmAction::UnsavedChanges(kind) => {
            let what = match kind {
                UnsavedKind::Usb => "USB passthrough",
                UnsavedKind::Pci => "PCI passthrough",
                UnsavedKind::SharedFolders => "shared folder",
                UnsavedKind::DiskPassthrough => "passthrough disk",
            };
            let message = format!("You have unsaved {} changes.", what);
            let mut dialog = ConfirmDialog::new("Unsaved Changes", &message);
            dialog.confirm_label = "Save (s)";
            dialog.extra_label = Some("Discard (d)");
            dialog.cancel_label = "Cancel (Esc)";
            dialog.render(frame.area(), frame.buffer_mut());
            return;
        }
    };

    ConfirmDialog::new(title, &message).render(frame.area(), frame.buffer_mut());
}

fn render_usb_devices(app: &App, frame: &mut Frame) {
    use ratatui::layout::{Constraint, Direction, Layout};
    use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

    let area = frame.area();
    let dialog_width = 80.min(area.width.saturating_sub(4));
    let dialog_height = 20.min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let selected_count = app.selected_usb_devices.len();
    let title = if selected_count > 0 {
        format!(" USB Passthrough ({} selected) ", selected_count)
    } else {
        " USB Passthrough ".to_string()
    };

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    // Add horizontal margins
    let h_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(2), // Left margin
            Constraint::Min(1),    // Content
            Constraint::Length(2), // Right margin
        ])
        .split(inner);

    // Split into padding, content, and help
    let v_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top padding
            Constraint::Min(4),    // Device list
            Constraint::Length(2), // Help text
        ])
        .split(h_chunks[1]);

    let content_area = v_chunks[1];
    let help_area = v_chunks[2];

    if app.usb_devices.is_empty() {
        let msg =
            Paragraph::new("No USB devices found.\n\nConnect a USB device and reopen this screen.")
                .style(Style::default().fg(Color::DarkGray))
                .alignment(Alignment::Center);
        frame.render_widget(msg, content_area);
    } else {
        let items: Vec<ListItem> = app
            .usb_devices
            .iter()
            .enumerate()
            .map(|(i, device)| {
                let selected = app.selected_usb_devices.contains(&i);
                let checkbox = if selected { "[✓]" } else { "[ ]" };
                let style = if i == app.selected_menu_item {
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD)
                } else if selected {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default().fg(Color::White)
                };

                let bootindex = app
                    .usb_bootindexes
                    .get(&(device.vendor_id, device.product_id))
                    .map(|b| format!("  [boot #{}]", b))
                    .unwrap_or_default();
                ListItem::new(format!(
                    "{} {} ({:04x}:{:04x}){}",
                    checkbox,
                    device.display_name(),
                    device.vendor_id,
                    device.product_id,
                    bootindex
                ))
                .style(style)
            })
            .collect();

        let mut state = ListState::default();
        state.select(Some(app.selected_menu_item));

        let list = List::new(items).highlight_symbol("> ");
        frame.render_stateful_widget(list, content_area, &mut state);
    }

    // Help text
    let help = Paragraph::new(
        "[Space] Toggle  [b] Boot index  [Enter/s] Save  [u] Install USB permissions  [Esc] Back",
    )
    .style(Style::default().fg(Color::DarkGray))
    .alignment(Alignment::Center);
    frame.render_widget(help, help_area);
}

fn render_search(app: &App, frame: &mut Frame) {
    use ratatui::widgets::{Block, Borders, Clear, Paragraph};

    let area = frame.area();
    let dialog_width = 40.min(area.width.saturating_sub(4));
    let dialog_height = 5;

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let block = Block::default()
        .title(" Search ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    let input =
        Paragraph::new(format!("/{}", app.search_query)).style(Style::default().fg(Color::White));
    frame.render_widget(input, inner);
}

fn render_file_browser(app: &App, frame: &mut Frame) {
    use crate::app::FileBrowserMode;
    use ratatui::layout::{Constraint, Direction, Layout};
    use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

    let show_default_iso_checkbox =
        app.wizard_state.is_some() && app.file_browser_mode == FileBrowserMode::Iso;

    let area = frame.area();
    let dialog_width = 60.min(area.width.saturating_sub(4));
    let base_height: u16 = 20;
    let dialog_height = (base_height + if show_default_iso_checkbox { 2 } else { 0 })
        .min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let title_prefix = match app.file_browser_mode {
        FileBrowserMode::Iso => "Select ISO",
        FileBrowserMode::RecoveryImage => "Select Recovery Image",
        FileBrowserMode::Disk => "Select Disk Image",
        FileBrowserMode::Directory => "Select Directory",
        FileBrowserMode::ImportConfig => "Select Config File",
        FileBrowserMode::Bios => "Select BIOS/ROM File",
        FileBrowserMode::Floppy => "Select Floppy Image",
        FileBrowserMode::SingleGpuRom => "Select GPU vBIOS ROM",
    };
    let title = format!(" {} - {} ", title_prefix, app.file_browser_dir.display());
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    // Add horizontal margins
    let h_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(2), // Left margin
            Constraint::Min(1),    // Content
            Constraint::Length(2), // Right margin
        ])
        .split(inner);

    // Vertical layout: top padding, content, optional checkbox footer.
    let v_constraints: Vec<Constraint> = if show_default_iso_checkbox {
        vec![
            Constraint::Length(1), // Top padding
            Constraint::Min(1),    // Content
            Constraint::Length(2), // Footer (checkbox + hint)
        ]
    } else {
        vec![Constraint::Length(1), Constraint::Min(1)]
    };

    let v_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(v_constraints)
        .split(h_chunks[1]);

    let content_area = v_chunks[1];

    if show_default_iso_checkbox {
        let footer_area = v_chunks[2];
        let is_default = app
            .config
            .default_iso_path
            .as_ref()
            .map(|p| p == &app.file_browser_dir)
            .unwrap_or(false);
        let mark = if is_default { "[x]" } else { "[ ]" };
        let line = Line::from(vec![
            Span::styled(mark, Style::default().fg(Color::Yellow)),
            Span::raw(" Set as Default ISO Path "),
            Span::styled("[d] toggle", Style::default().fg(Color::DarkGray)),
        ]);
        frame.render_widget(Paragraph::new(line), footer_area);
    }

    if app.file_browser_entries.is_empty() {
        let msg_text = match app.file_browser_mode {
            FileBrowserMode::Iso => "No ISO files found in this directory.",
            FileBrowserMode::RecoveryImage => {
                "No recovery images (.dmg, .qcow2) found in this directory."
            }
            FileBrowserMode::Disk => "No disk images found in this directory.",
            FileBrowserMode::Directory => "No subdirectories in this directory.",
            FileBrowserMode::ImportConfig => {
                "No config files (.xml, .conf) found in this directory."
            }
            FileBrowserMode::Bios => {
                "No firmware files (.bin, .rom, .qcow2, .fd) found in this directory."
            }
            FileBrowserMode::Floppy => {
                "No floppy images (.img, .ima, .flp, .vfd) found in this directory."
            }
            FileBrowserMode::SingleGpuRom => {
                "No vBIOS ROM files (.rom, .bin) found in this directory."
            }
        };
        let msg = ratatui::widgets::Paragraph::new(msg_text)
            .style(Style::default().fg(Color::DarkGray))
            .alignment(Alignment::Center);
        frame.render_widget(msg, content_area);
        return;
    }

    let items: Vec<ListItem> = app
        .file_browser_entries
        .iter()
        .map(|entry| {
            let prefix = if entry.name == "[Select This Directory]" {
                ">> "
            } else if entry.is_dir {
                "📁 "
            } else {
                "💿 "
            };
            ListItem::new(format!("{}{}", prefix, entry.name))
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(app.file_browser_selected));

    let list = List::new(items)
        .highlight_style(
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
                .bg(Color::DarkGray),
        )
        .highlight_symbol("> ");
    frame.render_stateful_widget(list, content_area, &mut state);
}

fn handle_file_browser(app: &mut App, key: KeyEvent) -> Result<()> {
    use crate::app::FileBrowserMode;

    match key.code {
        KeyCode::Esc => app.pop_screen(),
        KeyCode::Char('j') | KeyCode::Down => app.file_browser_next(),
        KeyCode::Char('k') | KeyCode::Up => app.file_browser_prev(),
        KeyCode::Char('d')
            if app.wizard_state.is_some() && app.file_browser_mode == FileBrowserMode::Iso =>
        {
            let already_default = app
                .config
                .default_iso_path
                .as_ref()
                .map(|p| p == &app.file_browser_dir)
                .unwrap_or(false);
            if already_default {
                app.config.default_iso_path = None;
            } else {
                app.config.default_iso_path = Some(app.file_browser_dir.clone());
            }
            match app.config.save() {
                Ok(()) => {
                    if app.config.default_iso_path.is_some() {
                        app.set_status("Default ISO path updated");
                    } else {
                        app.set_status("Default ISO path cleared");
                    }
                }
                Err(e) => app.set_status(format!("Failed to save config: {}", e)),
            }
        }
        KeyCode::Enter => {
            if let Some(selected_path) = app.file_browser_enter() {
                match app.file_browser_mode {
                    FileBrowserMode::Iso => {
                        // Check if we're in wizard mode
                        if app.wizard_state.is_some() {
                            // Set the ISO path in wizard state
                            if let Some(ref mut state) = app.wizard_state {
                                state.iso_path = Some(selected_path);
                                state.is_recovery_image = false;
                            }
                            app.pop_screen(); // Close file browser

                            // Proceed to next step
                            let _ = app.wizard_next_step();
                        } else {
                            // Normal boot mode - selected an ISO file
                            app.boot_mode = BootMode::Cdrom(selected_path);
                            app.pop_screen(); // Close file browser
                            app.pop_screen(); // Close boot options
                            app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                        }
                    }
                    FileBrowserMode::RecoveryImage => {
                        if app.wizard_state.is_some() {
                            if let Some(ref mut state) = app.wizard_state {
                                state.iso_path = Some(selected_path);
                                state.is_recovery_image = true;
                            }
                            app.pop_screen();
                            let _ = app.wizard_next_step();
                        } else {
                            // Boot options mode
                            app.boot_mode = BootMode::Recovery(selected_path);
                            app.pop_screen(); // Close file browser
                            app.pop_screen(); // Close boot options
                            app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                        }
                    }
                    FileBrowserMode::Disk => {
                        // Selected a disk file - must be in wizard mode
                        if let Some(ref mut state) = app.wizard_state {
                            state.existing_disk_path = Some(selected_path);
                        }
                        app.pop_screen(); // Close file browser, return to disk config step
                    }
                    FileBrowserMode::Bios => {
                        // Selected a ROM/BIOS file - must be in wizard mode
                        if let Some(ref mut state) = app.wizard_state {
                            state.bios_rom_path = Some(selected_path.clone());
                            state.qemu_config.bios_path = Some(selected_path);
                        }
                        app.pop_screen(); // Close file browser, return to ISO step
                    }
                    FileBrowserMode::Floppy => {
                        if app.wizard_state.is_some() {
                            if let Some(ref mut state) = app.wizard_state {
                                state.floppy_path = Some(selected_path);
                            }
                            app.pop_screen(); // Close file browser, return to ISO step (don't advance)
                        } else {
                            // Boot options mode
                            app.boot_mode = BootMode::Floppy(selected_path);
                            app.pop_screen(); // Close file browser
                            app.pop_screen(); // Close boot options
                            app.push_screen(Screen::Confirm(ConfirmAction::LaunchVm));
                        }
                    }
                    FileBrowserMode::SingleGpuRom => {
                        // Selected a GPU vBIOS ROM for single-GPU passthrough (#44)
                        let rom = selected_path.to_string_lossy().to_string();
                        if let Some(ref mut config) = app.single_gpu_config {
                            config.gpu_rom = Some(rom.clone());
                        }
                        app.pop_screen(); // Return to single-GPU setup screen
                                          // Persist so the ROM survives regeneration / app restart.
                        if let (Some(vm), Some(config)) =
                            (app.selected_vm(), app.single_gpu_config.as_ref())
                        {
                            if let Err(e) = crate::hardware::save_config(&vm.path, config) {
                                app.set_status(format!("vBIOS ROM set, but failed to save: {}", e));
                            } else {
                                app.set_status(format!("GPU vBIOS ROM set: {}", rom));
                            }
                        }
                    }
                    FileBrowserMode::Directory => {
                        // Directory selected (from [Select This Directory] entry)
                        app.add_shared_folder(selected_path.to_string_lossy().to_string());
                        app.pop_screen(); // Return to SharedFolders screen
                    }
                    FileBrowserMode::ImportConfig => {
                        // Selected a config file for import
                        match crate::vm::import::parse_config_file(&selected_path) {
                            Ok(vm) => {
                                app.pop_screen(); // Close file browser

                                let library_path = app.config.vm_library_path.clone();
                                if let Some(ref mut state) = app.import_state {
                                    state.vm_name = vm.name.clone();
                                    state.folder_name =
                                        crate::app::CreateWizardState::find_available_folder_name(
                                            &library_path,
                                            &crate::app::CreateWizardState::generate_folder_name(
                                                &vm.name,
                                            ),
                                        );
                                    let has_notes = !vm.import_notes.is_empty();
                                    state.selected_vm = Some(vm);
                                    state.error_message = None;
                                    state.field_focus = 0;

                                    if has_notes {
                                        state.warnings_acknowledged = false;
                                        state.step = crate::app::ImportStep::CompatibilityWarnings;
                                    } else {
                                        state.warnings_acknowledged = true;
                                        state.step = crate::app::ImportStep::ConfigureDisk;
                                    }
                                } else {
                                    // No import state - start fresh
                                    let has_notes = !vm.import_notes.is_empty();
                                    let source = vm.source.clone();
                                    let folder_name =
                                        crate::app::CreateWizardState::find_available_folder_name(
                                            &library_path,
                                            &crate::app::CreateWizardState::generate_folder_name(
                                                &vm.name,
                                            ),
                                        );
                                    let vm_name = vm.name.clone();
                                    let (step, warnings_acknowledged) = if has_notes {
                                        (crate::app::ImportStep::CompatibilityWarnings, false)
                                    } else {
                                        (crate::app::ImportStep::ConfigureDisk, true)
                                    };

                                    app.import_state = Some(crate::app::ImportWizardState {
                                        source: Some(source),
                                        vm_name,
                                        folder_name,
                                        selected_vm: Some(vm),
                                        step,
                                        warnings_acknowledged,
                                        ..crate::app::ImportWizardState::default()
                                    });
                                    app.push_screen(crate::app::Screen::ImportWizard);
                                }
                            }
                            Err(e) => {
                                if let Some(ref mut state) = app.import_state {
                                    state.error_message = Some(format!("Failed to parse: {}", e));
                                }
                                app.pop_screen(); // Close file browser
                            }
                        }
                    }
                }
            }
            // If it was a directory, file_browser_enter already navigated
        }
        _ => {}
    }
    Ok(())
}

fn render_text_input(app: &App, context: &TextInputContext, frame: &mut Frame) {
    use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

    let title = match context {
        TextInputContext::SnapshotName => " Enter Snapshot Name ",
        TextInputContext::RenameVm => " Enter New VM Name ",
        TextInputContext::ResizeVmDisk { .. } => " Increase Disk Size ",
    };

    let area = frame.area();
    let dialog_width = 50.min(area.width.saturating_sub(4));
    let dialog_height = if matches!(context, TextInputContext::ResizeVmDisk { .. }) {
        9
    } else {
        5
    };

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    let input = Paragraph::new(text_input_contents(context, &app.text_input_buffer))
        .style(Style::default().fg(Color::White))
        .wrap(Wrap { trim: false });
    frame.render_widget(input, inner);
}

fn handle_text_input(app: &mut App, context: TextInputContext, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc => {
            app.text_input_buffer.clear();
            app.pop_screen();
        }
        KeyCode::Enter => {
            let input = app.text_input_buffer.clone();

            let resize_vm_is_running = match &context {
                TextInputContext::ResizeVmDisk { vm_id, .. } => app.running_vms.contains_key(vm_id),
                _ => false,
            };
            if let Some(result) = execute_resize_input(
                &context,
                &input,
                resize_vm_is_running,
                crate::commands::qemu_img::resize_disk,
            ) {
                match result {
                    Ok(new_size_gib) => {
                        app.text_input_buffer.clear();
                        app.pop_screen();
                        app.set_status(format!(
                            "Disk increased to {new_size_gib} GiB; expand it inside the guest OS"
                        ));
                    }
                    Err(message) => app.set_status(message),
                }
                return Ok(());
            }

            app.text_input_buffer.clear();
            app.pop_screen();

            match context {
                TextInputContext::SnapshotName => {
                    if !input.is_empty() {
                        if let Some(vm) = app.selected_vm() {
                            if app.running_vms.contains_key(&vm.id) {
                                app.set_status(
                                    "Cannot create a snapshot while the VM is running. Shut it down first.",
                                );
                            } else if let Some(disk) = vm.config.primary_disk() {
                                // Spawn background thread for snapshot creation
                                let disk_path = disk.path.clone();
                                let name = input.clone();
                                let tx = app.background_tx.clone();
                                app.loading = true;
                                app.set_status(format!("Creating snapshot: {}...", name));

                                thread::spawn(move || {
                                    let result = crate::vm::create_snapshot(&disk_path, &name);
                                    let _ = tx.send(BackgroundResult::SnapshotCreated {
                                        name,
                                        success: result.is_ok(),
                                        error: result.err().map(|e| e.to_string()),
                                    });
                                });
                            }
                        }
                    }
                }
                TextInputContext::RenameVm => {
                    if !input.is_empty() {
                        if let Some(vm) = app.selected_vm().cloned() {
                            match crate::vm::lifecycle::rename_vm(&vm, &input) {
                                Ok(()) => {
                                    app.set_status(format!("Renamed to: {}", input));
                                    // Refresh to pick up the new name
                                    let _ = app.refresh_vms();
                                }
                                Err(e) => {
                                    app.set_status(format!("Error renaming: {}", e));
                                }
                            }
                        }
                    }
                }
                TextInputContext::ResizeVmDisk { .. } => unreachable!(),
            }
        }
        KeyCode::Backspace => {
            app.text_input_buffer.pop();
        }
        KeyCode::Char(c) => {
            // Allow different characters based on context
            let allowed = match context {
                TextInputContext::SnapshotName => {
                    // Only safe characters for snapshot names
                    c.is_alphanumeric() || c == '-' || c == '_' || c == '.'
                }
                TextInputContext::RenameVm => {
                    // Allow more characters for VM display names
                    c.is_alphanumeric()
                        || c == '-'
                        || c == '_'
                        || c == '.'
                        || c == ' '
                        || c == '('
                        || c == ')'
                }
                TextInputContext::ResizeVmDisk { .. } => c.is_ascii_digit(),
            };
            if allowed {
                app.text_input_buffer.push(c);
            }
        }
        _ => {}
    }
    Ok(())
}

fn render_error_dialog(app: &App, frame: &mut Frame) {
    use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

    let area = frame.area();
    // Make error dialog larger and more prominent
    let dialog_width = 80.min(area.width.saturating_sub(4));
    let dialog_height = 20.min(area.height.saturating_sub(4));

    let dialog_area = centered_rect(dialog_width, dialog_height, area);
    frame.render_widget(Clear, dialog_area);

    let block = Block::default()
        .title(" ⚠ Error ")
        .title_bottom(" [↑/↓ or j/k] Scroll  [Enter/Esc] Close ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Red).add_modifier(Modifier::BOLD))
        .style(Style::default().bg(Color::Black));

    let inner = block.inner(dialog_area);
    frame.render_widget(block, dialog_area);

    let error_text = app.error_detail.as_deref().unwrap_or("No error details");

    // Add visual separator and formatting
    let formatted_error = format!("{}\n\n─────────────────────────────────────────\nCheck the QEMU configuration or launch.sh script for issues.", error_text);

    let paragraph = Paragraph::new(formatted_error)
        .style(Style::default().fg(Color::White))
        .wrap(Wrap { trim: false })
        .scroll((app.error_scroll, 0));
    frame.render_widget(paragraph, inner);
}

fn handle_error_dialog(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc | KeyCode::Enter => {
            app.error_detail = None;
            app.error_scroll = 0;
            app.pop_screen();
        }
        KeyCode::Char('j') | KeyCode::Down => {
            app.error_scroll = app.error_scroll.saturating_add(1);
        }
        KeyCode::Char('k') | KeyCode::Up => {
            app.error_scroll = app.error_scroll.saturating_sub(1);
        }
        _ => {}
    }
    Ok(())
}

fn handle_single_gpu_instructions(app: &mut App, key: KeyEvent) -> Result<()> {
    match key.code {
        KeyCode::Esc | KeyCode::Enter => {
            app.single_gpu_show_instructions = false;
            app.pop_screen();
        }
        _ => {}
    }
    Ok(())
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::qemu_img::DiskImageInfo;
    use crate::vm::qemu_config::{DiskConfig, DiskFormat, DiskRole};
    use crate::vm::QemuConfig;
    use std::cell::Cell;

    #[test]
    fn switching_from_spice_updates_audio_in_every_boot_mode() {
        use crate::vm::{create::generate_launch_script_with_os, graphics::Change};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launch.sh");
        let config = crate::wizard_types::WizardQemuConfig {
            display: "spice-app".into(),
            vga: "virtio".into(),
            ..Default::default()
        };
        let original =
            generate_launch_script_with_os("Test", "disk.qcow2", None, false, &config, None, None);
        let branches = original.matches("-display spice-app").count();
        assert!(branches > 1);
        std::fs::write(&path, original).unwrap();
        update_vm_display(&path, "sdl").unwrap();
        update_graphics(&path, Change::Venus, None).unwrap();
        let updated = std::fs::read_to_string(&path).unwrap();
        assert_eq!(updated.matches("-display sdl,gl=on").count(), branches);
        assert_eq!(updated.matches("-audiodev pa,id=audio0").count(), branches);
        assert!(!updated.contains("-audiodev spice"));
        assert!(updated.contains("venus=on"));
        update_graphics(&path, Change::OpenGl, None).unwrap();
        update_vm_display(&path, "spice-app").unwrap();
        let restored = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            restored.matches("-audiodev spice,id=audio0").count(),
            branches
        );
        assert!(!restored.contains("-audiodev pa"));
    }

    #[test]
    fn disable_display_only_gl_on_implicit_vga_then_switch_backend() {
        use crate::vm::graphics::Change;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launch.sh");
        let script = "qemu-system-x86_64 -display gtk,gl=on\n";
        std::fs::write(&path, script).unwrap();
        assert!(update_vm_display(&path, "none").is_err());
        update_graphics(&path, Change::OpenGl, None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "qemu-system-x86_64 -display gtk\n"
        );
        update_vm_display(&path, "none").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "qemu-system-x86_64 -display none\n"
        );
        assert!(update_graphics(&path, Change::Venus, None).is_err());
    }

    #[test]
    fn unresolved_video_devices_never_leave_a_partial_display_edit() {
        use crate::vm::graphics::Change;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launch.sh");
        for prefix in [
            "VIDEO=(-device virtio-vga-gl)",
            "VIDEO=(\n    -device\n    virtio-vga-gl\n)",
            "VIDEO=(-device \"$GPU\")",
            "VM_CURATOR_VIDEO_DEVICE=virtio-vga-gl\nVM_CURATOR_VIDEO_ARGS=(-device \"$VM_CURATOR_VIDEO_DEVICE\")",
        ] {
            let original = format!("{prefix}\nqemu-system-x86_64 \"${{VIDEO[@]}}\" -display sdl,gl=on\n");
            std::fs::write(&path,&original).unwrap();
            assert!(update_graphics(&path, Change::OpenGl, None).is_err());
            assert!(update_vm_display(&path,"none").is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(),original);
        }
    }

    #[test]
    fn unsafe_graphics_edits_leave_launch_script_untouched() {
        use crate::vm::graphics::Change;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launch.sh");
        for original in [
            "DISPLAY_ARGS=\"-display sdl,gl=on\"\nqemu-system-x86_64 -device virtio-vga-gl $DISPLAY_ARGS\n",
            "qemu-system-x86_64 -vga std -display gtk -name \"test -vga std\"\n",
            "message=\"example\n-vga std -display gtk\n\"\nqemu-system-x86_64 -vga std -display gtk\n",
            "cat <<'EOF'\n-vga std -display gtk\nEOF\nqemu-system-x86_64 -vga std -display gtk\n",
            "if true; then\nqemu-system-x86_64 -vga std -display gtk\n",
        ] {
            std::fs::write(&path, original).unwrap();
            assert!(update_graphics(&path, Change::Venus, None).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
            assert!(update_vm_display(&path, "sdl").is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[test]
    fn display_requires_gl_support_until_opengl_is_disabled() {
        use crate::vm::graphics::Change;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("launch.sh");
        let marker = dir.path().join("executed");
        std::fs::write(
            &path,
            format!(
                "touch '{}'\nqemu-system-x86_64 -vga std -display gtk\n",
                marker.display()
            ),
        )
        .unwrap();
        for change in [Change::Venus, Change::Venus, Change::Blobs] {
            update_graphics(&path, change, None).unwrap();
            let before = std::fs::read_to_string(&path).unwrap();
            for backend in ["none", "vnc", "spice-app"] {
                assert!(update_vm_display(&path, backend).is_err());
                assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
            }
        }
        update_vm_display(&path, "gtk").unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("-display gtk,gl=on"));
        update_graphics(&path, Change::OpenGl, None).unwrap();
        update_vm_display(&path, "none").unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .ends_with("-display none\n"));
        assert!(!marker.exists());
    }

    fn vm_with_disks(disks: Vec<DiskConfig>) -> crate::vm::DiscoveredVm {
        crate::vm::DiscoveredVm {
            id: "test-vm".to_string(),
            path: PathBuf::from("/vms/test-vm"),
            launch_script: PathBuf::from("/vms/test-vm/launch.sh"),
            config: QemuConfig {
                disks,
                ..QemuConfig::default()
            },
            custom_name: None,
            os_profile: None,
            notes: None,
        }
    }

    fn disk(path: &str, role: DiskRole) -> DiskConfig {
        DiskConfig {
            path: PathBuf::from(path),
            format: DiskFormat::Raw,
            interface: "virtio".to_string(),
            role,
        }
    }

    fn unexpected_disk_inspection(_: &std::path::Path) -> Result<DiskImageInfo> {
        panic!("this workflow outcome must not inspect a disk")
    }

    #[test]
    fn resize_targets_selects_the_only_virtual_system_disk() {
        let vm = vm_with_disks(vec![
            disk("firmware.img", DiskRole::Firmware),
            disk("/dev/sdb", DiskRole::System),
            disk("primary.raw", DiskRole::System),
        ]);

        assert_eq!(
            resize_targets(Some(&vm), false).unwrap(),
            vec![ResizeTarget {
                vm_id: "test-vm".to_string(),
                disk_path: PathBuf::from("primary.raw"),
            }]
        );
    }

    #[test]
    fn resize_target_rejects_invalid_vm_states() {
        assert_eq!(resize_targets(None, false), Err("No VM selected"));

        let no_disk = vm_with_disks(Vec::new());
        assert_eq!(
            resize_targets(Some(&no_disk), false),
            Err("No virtual system disk found")
        );

        let physical = vm_with_disks(vec![disk("/dev/sdb", DiskRole::System)]);
        assert_eq!(
            resize_targets(Some(&physical), false),
            Err("Physical disks cannot be resized here")
        );
        assert_eq!(
            resize_targets(Some(&physical), true),
            Err("Stop the VM before resizing its disk")
        );

        let firmware_only = vm_with_disks(vec![disk("firmware.img", DiskRole::Firmware)]);
        assert_eq!(
            resize_targets(Some(&firmware_only), false),
            Err("No virtual system disk found")
        );
    }

    #[test]
    fn resize_targets_returns_each_distinct_virtual_system_disk() {
        let vm = vm_with_disks(vec![
            disk("data.raw", DiskRole::System),
            disk("os.raw", DiskRole::System),
        ]);

        assert_eq!(
            resize_targets(Some(&vm), false).unwrap(),
            vec![
                ResizeTarget {
                    vm_id: "test-vm".to_string(),
                    disk_path: PathBuf::from("data.raw"),
                },
                ResizeTarget {
                    vm_id: "test-vm".to_string(),
                    disk_path: PathBuf::from("os.raw"),
                },
            ]
        );
    }

    #[test]
    fn resize_picker_targets_the_selected_disk() {
        let disk_paths = vec![PathBuf::from("data.raw"), PathBuf::from("os.raw")];

        assert_eq!(
            resize_target_at("test-vm", &disk_paths, 1),
            Some(ResizeTarget {
                vm_id: "test-vm".to_string(),
                disk_path: PathBuf::from("os.raw"),
            })
        );
        assert_eq!(resize_target_at("test-vm", &disk_paths, 2), None);
    }

    #[test]
    fn resize_workflow_returns_the_next_screen_without_real_qemu_img() {
        let single_disk_vm = vm_with_disks(vec![disk("os.raw", DiskRole::System)]);
        let screen = begin_resize_workflow(Some(&single_disk_vm), false, |path| {
            assert_eq!(path, PathBuf::from("os.raw"));
            Ok(DiskImageInfo {
                format: "raw".to_string(),
                virtual_size: 8 * 1024 * 1024 * 1024,
            })
        })
        .unwrap();
        assert_eq!(
            screen,
            Screen::TextInput(TextInputContext::ResizeVmDisk {
                vm_id: "test-vm".to_string(),
                disk_path: PathBuf::from("os.raw"),
                current_size_bytes: 8 * 1024 * 1024 * 1024,
            })
        );

        let multiple_disk_vm = vm_with_disks(vec![
            disk("os.raw", DiskRole::System),
            disk("data.raw", DiskRole::System),
        ]);
        let inspected = Cell::new(false);
        let screen = begin_resize_workflow(Some(&multiple_disk_vm), false, |_| {
            inspected.set(true);
            anyhow::bail!("picker should open before inspection")
        })
        .unwrap();
        assert_eq!(
            screen,
            Screen::ResizeDiskPicker {
                vm_id: "test-vm".to_string(),
                disk_paths: vec![PathBuf::from("os.raw"), PathBuf::from("data.raw")],
                selected: 0,
            }
        );
        assert!(!inspected.get());
    }

    #[test]
    fn resize_workflow_rejects_running_vm_before_inspection() {
        let vm = vm_with_disks(vec![disk("os.raw", DiskRole::System)]);
        let inspected = Cell::new(false);

        let error = begin_resize_workflow(Some(&vm), true, |_| {
            inspected.set(true);
            anyhow::bail!("running VM must not be inspected")
        })
        .unwrap_err();

        assert_eq!(error, "Stop the VM before resizing its disk");
        assert!(!inspected.get());
    }

    #[test]
    fn resize_picker_outcomes_cover_navigation_and_selection() {
        let picker = Screen::ResizeDiskPicker {
            vm_id: "test-vm".to_string(),
            disk_paths: vec![PathBuf::from("os.raw"), PathBuf::from("data.raw")],
            selected: 0,
        };
        assert_eq!(
            resize_picker_outcome(&picker, KeyCode::Down, false, unexpected_disk_inspection),
            ResizePickerOutcome::Select(1)
        );
        assert_eq!(
            resize_picker_outcome(&picker, KeyCode::Up, false, unexpected_disk_inspection),
            ResizePickerOutcome::Select(0)
        );
        assert_eq!(
            resize_picker_outcome(&picker, KeyCode::Esc, false, unexpected_disk_inspection),
            ResizePickerOutcome::Cancel
        );
        assert_eq!(
            resize_picker_outcome(
                &picker,
                KeyCode::Char('x'),
                false,
                unexpected_disk_inspection,
            ),
            ResizePickerOutcome::NoChange
        );

        let picker = Screen::ResizeDiskPicker {
            vm_id: "test-vm".to_string(),
            disk_paths: vec![PathBuf::from("os.raw"), PathBuf::from("data.raw")],
            selected: 1,
        };
        assert_eq!(
            resize_picker_outcome(&picker, KeyCode::Down, false, unexpected_disk_inspection),
            ResizePickerOutcome::Select(1)
        );
        assert_eq!(
            resize_picker_outcome(&picker, KeyCode::Enter, false, |path| {
                assert_eq!(path, PathBuf::from("data.raw"));
                Ok(DiskImageInfo {
                    format: "raw".to_string(),
                    virtual_size: 12 * 1024 * 1024 * 1024,
                })
            }),
            ResizePickerOutcome::OpenSizeDialog(Screen::TextInput(
                TextInputContext::ResizeVmDisk {
                    vm_id: "test-vm".to_string(),
                    disk_path: PathBuf::from("data.raw"),
                    current_size_bytes: 12 * 1024 * 1024 * 1024,
                }
            ))
        );
    }

    #[test]
    fn resize_picker_rechecks_running_state_before_inspection() {
        let picker = Screen::ResizeDiskPicker {
            vm_id: "test-vm".to_string(),
            disk_paths: vec![PathBuf::from("os.raw")],
            selected: 0,
        };
        let inspected = Cell::new(false);

        let outcome = resize_picker_outcome(&picker, KeyCode::Enter, true, |_| {
            inspected.set(true);
            anyhow::bail!("running VM must not be inspected")
        });

        assert_eq!(
            outcome,
            ResizePickerOutcome::Error("Stop the VM before resizing its disk".to_string())
        );
        assert!(!inspected.get());
    }

    #[test]
    fn resize_picker_reports_stale_selection_without_inspection() {
        let picker = Screen::ResizeDiskPicker {
            vm_id: "test-vm".to_string(),
            disk_paths: vec![PathBuf::from("os.raw")],
            selected: 1,
        };
        let inspected = Cell::new(false);

        let outcome = resize_picker_outcome(&picker, KeyCode::Enter, false, |_| {
            inspected.set(true);
            anyhow::bail!("stale selection must not be inspected")
        });

        assert_eq!(
            outcome,
            ResizePickerOutcome::Error("No virtual system disk selected".to_string())
        );
        assert!(!inspected.get());
    }

    #[test]
    fn resize_picker_preserves_inspection_errors() {
        let picker = Screen::ResizeDiskPicker {
            vm_id: "test-vm".to_string(),
            disk_paths: vec![PathBuf::from("os.raw")],
            selected: 0,
        };

        let outcome = resize_picker_outcome(&picker, KeyCode::Enter, false, |path| {
            assert_eq!(path, PathBuf::from("os.raw"));
            anyhow::bail!("unreadable image")
        });

        assert_eq!(
            outcome,
            ResizePickerOutcome::Error(
                "Could not inspect selected disk: unreadable image".to_string()
            )
        );
    }

    #[test]
    fn resize_target_deduplicates_repeated_references_to_the_same_disk() {
        let vm = vm_with_disks(vec![
            disk("primary.raw", DiskRole::System),
            disk("primary.raw", DiskRole::System),
        ]);

        assert_eq!(
            resize_targets(Some(&vm), false).unwrap(),
            vec![ResizeTarget {
                vm_id: "test-vm".to_string(),
                disk_path: PathBuf::from("primary.raw"),
            }]
        );
    }

    #[test]
    fn resize_dialog_identifies_the_exact_disk() {
        let context = TextInputContext::ResizeVmDisk {
            vm_id: "test-vm".to_string(),
            disk_path: PathBuf::from("/vms/test-vm/os.raw"),
            current_size_bytes: 8 * 1024 * 1024 * 1024,
        };

        assert_eq!(
            text_input_contents(&context, "16"),
            "Disk: /vms/test-vm/os.raw\nCurrent: 8.00 GiB  New total: 16_ GiB\n\nExpand the partition/filesystem inside the guest afterward."
        );
    }

    #[test]
    fn resize_size_accepts_only_positive_whole_gibibytes() {
        assert_eq!(parse_resize_size_gib(" 42 "), Ok(42));
        assert_eq!(parse_resize_size_gib(""), Err(INVALID_RESIZE_SIZE));
        assert_eq!(parse_resize_size_gib("0"), Err(INVALID_RESIZE_SIZE));
        assert_eq!(parse_resize_size_gib("1.5"), Err(INVALID_RESIZE_SIZE));
        assert_eq!(parse_resize_size_gib("-1"), Err(INVALID_RESIZE_SIZE));
        assert_eq!(
            parse_resize_size_gib("18446744073709551616"),
            Err(INVALID_RESIZE_SIZE)
        );
    }

    #[test]
    fn prepare_resize_dialog_is_independent_from_qemu_img() {
        let vm = vm_with_disks(vec![disk("primary.raw", DiskRole::System)]);

        let target = resize_targets(Some(&vm), false).unwrap().remove(0);
        let (target, current_size_bytes) = prepare_resize_dialog(target, |path| {
            assert_eq!(path, PathBuf::from("primary.raw"));
            Ok(DiskImageInfo {
                format: "raw".to_string(),
                virtual_size: 8 * 1024 * 1024 * 1024,
            })
        })
        .unwrap();

        assert_eq!(target.vm_id, "test-vm");
        assert_eq!(current_size_bytes, 8 * 1024 * 1024 * 1024);
    }

    #[test]
    fn prepare_resize_dialog_reports_inspection_failure() {
        let vm = vm_with_disks(vec![disk("primary.raw", DiskRole::System)]);

        let target = resize_targets(Some(&vm), false).unwrap().remove(0);
        let error =
            prepare_resize_dialog(target, |_| anyhow::bail!("unreadable image")).unwrap_err();

        assert_eq!(error, "Could not inspect selected disk: unreadable image");
    }

    #[test]
    fn resize_targets_rejects_invalid_vm_states_before_inspection() {
        assert_eq!(resize_targets(None, false).unwrap_err(), "No VM selected");

        let vm = vm_with_disks(vec![disk("primary.raw", DiskRole::System)]);
        assert_eq!(
            resize_targets(Some(&vm), true).unwrap_err(),
            "Stop the VM before resizing its disk"
        );
    }

    #[test]
    fn execute_resize_request_passes_stable_target_and_size() {
        let target = ResizeTarget {
            vm_id: "test-vm".to_string(),
            disk_path: PathBuf::from("primary.raw"),
        };

        let new_size = execute_resize_request(&target, "16", false, |path, size| {
            assert_eq!(path, PathBuf::from("primary.raw"));
            assert_eq!(size, 16);
            Ok(())
        })
        .unwrap();

        assert_eq!(new_size, 16);
    }

    #[test]
    fn execute_resize_request_does_not_run_for_invalid_or_running_vm() {
        let target = ResizeTarget {
            vm_id: "test-vm".to_string(),
            disk_path: PathBuf::from("primary.raw"),
        };
        let called = Cell::new(false);
        let error = execute_resize_request(&target, "invalid", false, |_, _| {
            called.set(true);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error, INVALID_RESIZE_SIZE);
        assert!(!called.get());

        let error = execute_resize_request(&target, "16", true, |_, _| {
            called.set(true);
            Ok(())
        })
        .unwrap_err();
        assert_eq!(error, "Stop the VM before resizing its disk");
        assert!(!called.get());
    }

    #[test]
    fn execute_resize_request_reports_resize_failure() {
        let target = ResizeTarget {
            vm_id: "test-vm".to_string(),
            disk_path: PathBuf::from("primary.raw"),
        };

        let error = execute_resize_request(&target, "16", false, |_, _| {
            anyhow::bail!("permission denied")
        })
        .unwrap_err();

        assert_eq!(error, "Could not resize disk: permission denied");
    }

    #[test]
    fn resize_input_routes_the_context_target_to_the_resize_operation() {
        let context = TextInputContext::ResizeVmDisk {
            vm_id: "test-vm".to_string(),
            disk_path: PathBuf::from("data.raw"),
            current_size_bytes: 8 * 1024 * 1024 * 1024,
        };
        let called = Cell::new(false);

        let result = execute_resize_input(&context, "16", false, |path, size| {
            assert_eq!(path, PathBuf::from("data.raw"));
            assert_eq!(size, 16);
            called.set(true);
            Ok(())
        });

        assert_eq!(result, Some(Ok(16)));
        assert!(called.get());
        assert_eq!(
            execute_resize_input(&TextInputContext::RenameVm, "16", false, |_, _| {
                panic!("non-resize input must not invoke the resize operation")
            }),
            None
        );
    }

    #[test]
    fn gl_toggle_keeps_window_size_override_in_sync() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("launch.sh");
        std::fs::write(
            &script,
            "VM_CURATOR_VIDEO_DEVICE=virtio-vga\n\
             VM_CURATOR_VIDEO_ARGS=(-vga virtio)\n\
             qemu-system-x86_64 \\\n\
             \x20   \"${VM_CURATOR_VIDEO_ARGS[@]}\" \\\n\
             \x20   -display gtk\n",
        )
        .unwrap();

        update_graphics(&script, crate::vm::graphics::Change::OpenGl, None).unwrap();
        let enabled = std::fs::read_to_string(&script).unwrap();
        assert!(enabled.contains("VM_CURATOR_VIDEO_DEVICE=virtio-vga-gl"));
        assert!(enabled.contains("VM_CURATOR_VIDEO_ARGS=(-device virtio-vga-gl)"));
        assert!(enabled.contains("-display gtk,gl=on"));

        update_graphics(&script, crate::vm::graphics::Change::OpenGl, None).unwrap();
        let disabled = std::fs::read_to_string(&script).unwrap();
        assert!(disabled.contains("VM_CURATOR_VIDEO_DEVICE=virtio-vga"));
        assert!(disabled.contains("VM_CURATOR_VIDEO_ARGS=(-vga virtio)"));
        assert!(disabled.contains("-display gtk"));
        assert!(!disabled.contains("gl=on"));
    }

    fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let config = crate::config::Config {
            vm_library_path: dir.path().to_path_buf(),
            ..crate::config::Config::default()
        };
        let app = App::new_with_progress(config, |_, _, _| {}).unwrap();
        (dir, app)
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn char_to_byte_handles_multibyte_and_out_of_range() {
        assert_eq!(char_to_byte("a—b", 0), 0);
        assert_eq!(char_to_byte("a—b", 1), 1);
        assert_eq!(char_to_byte("a—b", 2), 4);
        assert_eq!(char_to_byte("a—b", 3), 5);
        assert_eq!(char_to_byte("a—b", 99), 5);
    }

    /// Both editors used the cursor column as a byte offset and panicked on
    /// non-ASCII text, e.g. the em-dash vm-curator writes into launch.sh.
    #[test]
    fn editors_survive_non_ascii_lines() {
        type Handler = fn(&mut App, KeyEvent) -> Result<()>;
        let handlers: [Handler; 2] = [handle_raw_script, handle_edit_notes];
        for handler in handlers {
            let (_dir, mut app) = test_app();
            app.script_editor_lines = vec!["é — ü".to_string(), "日本".to_string()];
            app.script_editor_cursor = (0, 0);
            app.script_editor_h_scroll = 0;

            // Walk right across every character, typing and deleting as we go.
            for _ in 0..3 {
                handler(&mut app, press(KeyCode::Right)).unwrap();
            }
            handler(&mut app, press(KeyCode::Char('ß'))).unwrap();
            assert_eq!(app.script_editor_lines[0], "é —ß ü");
            handler(&mut app, press(KeyCode::Backspace)).unwrap();
            handler(&mut app, press(KeyCode::Backspace)).unwrap();
            assert_eq!(app.script_editor_lines[0], "é  ü");
            handler(&mut app, press(KeyCode::Delete)).unwrap();
            assert_eq!(app.script_editor_lines[0], "é ü");
            handler(&mut app, press(KeyCode::Tab)).unwrap();
            handler(&mut app, press(KeyCode::Enter)).unwrap();
            assert_eq!(app.script_editor_lines[0], "é     ");
            assert_eq!(app.script_editor_lines[1], "ü");

            // End of a multi-byte line, then join lines both ways.
            handler(&mut app, press(KeyCode::Down)).unwrap();
            handler(&mut app, press(KeyCode::End)).unwrap();
            assert_eq!(app.script_editor_cursor, (2, 2));
            handler(&mut app, press(KeyCode::Home)).unwrap();
            handler(&mut app, press(KeyCode::Backspace)).unwrap();
            assert_eq!(app.script_editor_lines[1], "ü日本");
            assert_eq!(app.script_editor_cursor, (1, 1));
        }
    }

    fn pci(addr: &str, class_code: u32, group: u32) -> crate::hardware::PciDevice {
        crate::hardware::PciDevice {
            address: addr.to_string(),
            vendor_id: 0x10de,
            device_id: 0x2860,
            class_code,
            vendor_name: "Vendor".to_string(),
            device_name: "Device".to_string(),
            driver: None,
            iommu_group: Some(group),
            is_boot_vga: false,
            subsystem_vendor_id: 0,
            subsystem_device_id: 0,
        }
    }

    /// The PCI screen's cursor used to start on index 0 - normally the host
    /// bridge, which the list hides - and Space selected it.
    #[test]
    fn pci_space_cannot_select_hidden_host_bridge() {
        let (_dir, mut app) = test_app();
        app.pci_devices = vec![
            pci("0000:00:00.0", 0x060000, 0), // host bridge
            pci("0000:04:00.0", 0x030000, 7), // GPU
        ];
        app.selected_pci_devices.clear();
        app.config.enable_multi_gpu_passthrough = true;
        app.screen = Screen::PciPassthrough;

        // Stale cursor on the hidden device: Space must not select it.
        app.selected_menu_item = 0;
        screens::pci_passthrough::handle_key(&mut app, press(KeyCode::Char(' '))).unwrap();
        assert!(app.selected_pci_devices.is_empty());

        // And the model refuses infrastructure outright.
        assert!(app.toggle_pci_device(0).is_empty());
        assert!(app.selected_pci_devices.is_empty());

        assert_eq!(screens::pci_passthrough::first_relevant_index(&app), 1);
    }

    /// The Boot Options choice leaked into later launches: after an install
    /// boot (or a cancelled one), Enter on the main menu booted the installer
    /// again instead of the disk.
    #[test]
    fn boot_mode_is_one_shot() {
        let (_dir, mut app) = test_app();
        app.boot_mode = BootMode::Install;
        assert_eq!(app.take_launch_options().boot_mode, BootMode::Install);
        assert_eq!(app.boot_mode, BootMode::Normal);
        assert_eq!(app.take_launch_options().boot_mode, BootMode::Normal);
    }

    /// Wait for the worker thread behind `app.loading`, as the event loop does.
    fn wait_for_background(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.loading {
            assert!(
                Instant::now() < deadline,
                "background operation never finished"
            );
            std::thread::sleep(Duration::from_millis(5));
            app.check_background_results();
        }
    }

    /// Creating a VM (which may copy a multi-gigabyte disk) must not run on
    /// the UI thread: Enter returns at once with the app marked busy, and the
    /// wizard is closed by the result arriving on the background channel.
    #[test]
    fn create_runs_in_background_and_finishes_the_wizard() {
        use crate::wizard_types::{CreateWizardState, DiskAction, WizardDiskSource, WizardStep};

        let (dir, mut app) = test_app();
        let source = dir.path().join("source.raw");
        std::fs::write(&source, b"raw disk fixture").unwrap();

        app.wizard_state = Some(CreateWizardState {
            step: WizardStep::Confirm,
            vm_name: "Background VM".to_string(),
            folder_name: "background-vm".to_string(),
            disk_source: WizardDiskSource::ExistingImage,
            existing_disk_path: Some(source),
            existing_disk_action: DiskAction::Copy,
            auto_launch: false,
            ..CreateWizardState::default()
        });
        app.push_screen(Screen::CreateWizard);

        screens::create_wizard::handle_key(&mut app, press(KeyCode::Enter)).unwrap();
        assert!(app.loading, "creation should be handed to a worker thread");
        assert!(app.loading_message.is_some());
        assert!(
            app.wizard_state.is_some(),
            "wizard stays open until the result arrives"
        );

        wait_for_background(&mut app);
        assert!(app.loading_message.is_none());
        assert!(app.wizard_state.is_none());
        assert_ne!(app.screen, Screen::CreateWizard);
        assert!(dir.path().join("background-vm/launch.sh").exists());
        assert_eq!(
            std::fs::read(dir.path().join("background-vm/background-vm.raw")).unwrap(),
            b"raw disk fixture"
        );
        assert!(app.vms.iter().any(|vm| vm.id == "background-vm"));
    }

    /// A failed creation reports into the still-open wizard.
    #[test]
    fn create_failure_is_reported_in_the_wizard() {
        use crate::wizard_types::{CreateWizardState, DiskAction, WizardDiskSource, WizardStep};

        let (dir, mut app) = test_app();
        app.wizard_state = Some(CreateWizardState {
            step: WizardStep::Confirm,
            vm_name: "Broken".to_string(),
            folder_name: "broken".to_string(),
            disk_source: WizardDiskSource::ExistingImage,
            existing_disk_path: Some(dir.path().join("does-not-exist.raw")),
            existing_disk_action: DiskAction::Copy,
            ..CreateWizardState::default()
        });
        app.push_screen(Screen::CreateWizard);

        screens::create_wizard::handle_key(&mut app, press(KeyCode::Enter)).unwrap();
        wait_for_background(&mut app);

        let state = app
            .wizard_state
            .as_ref()
            .expect("wizard stays open on failure");
        let message = state.error_message.clone().unwrap_or_default();
        assert!(message.contains("Failed to create VM"), "{message}");
        assert_eq!(app.screen, Screen::CreateWizard);
    }
}
