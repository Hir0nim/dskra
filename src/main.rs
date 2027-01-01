mod app;
mod ext4;
mod scanner;
mod tree;
mod treemap;
mod ui;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use crossterm::cursor::SetCursorStyle;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use app::{App, Modal};
use scanner::{select_scanner, ScanOptions, ScanProgress, ScanStats};
use tree::{Node, Snapshot};

struct CliArgs {
    path: PathBuf,
    one_fs: bool,
    skip_virtual: bool,
    save_path: Option<PathBuf>,
    load_path: Option<PathBuf>,
}

fn parse_args() -> Result<CliArgs, String> {
    let mut path = None;
    let mut one_fs = true;
    let mut skip_virtual = true;
    let mut save_path = None;
    let mut load_path = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "dskra - fast terminal disk usage analyzer\n\n\
                     Usage: dskra [OPTIONS] [PATH]\n\n\
                     Options:\n\
                       -x, --one-fs       Stay on one filesystem (default)\n\
                       -X, --all-fs       Cross filesystem mount boundaries\n\
                           --no-skip-virt Do not skip /proc, /sys, /dev, /run\n\
                           --save <FILE>  Scan PATH, write JSON snapshot, and exit\n\
                           --load <FILE>  Open a previously saved JSON snapshot\n\
                       -h, --help         Show this help"
                );
                std::process::exit(0);
            }
            "-x" | "--one-fs" => one_fs = true,
            "-X" | "--all-fs" => one_fs = false,
            "--no-skip-virt" => skip_virtual = false,
            "--save" => {
                let p = args
                    .next()
                    .ok_or_else(|| "--save requires a file path".to_string())?;
                save_path = Some(PathBuf::from(p));
            }
            "--load" => {
                let p = args
                    .next()
                    .ok_or_else(|| "--load requires a file path".to_string())?;
                load_path = Some(PathBuf::from(p));
            }
            s if s.starts_with('-') => return Err(format!("unknown flag: {s}")),
            s => {
                if path.is_some() {
                    return Err(format!("unexpected extra path: {s}"));
                }
                path = Some(PathBuf::from(s));
            }
        }
    }

    let path = path.unwrap_or_else(|| PathBuf::from("."));
    Ok(CliArgs {
        path,
        one_fs,
        skip_virtual,
        save_path,
        load_path,
    })
}

fn run_scan_with_progress(target: &PathBuf, opts: &ScanOptions) -> io::Result<(Node, ScanStats)> {
    let progress = ScanProgress::default();
    let scan_progress = progress.clone();
    let scan_target = target.clone();
    let scan_opts = opts.clone();
    let scanner = select_scanner(target, opts);
    let backend_name = scanner.name();

    let handle = thread::spawn(move || scanner.scan(&scan_target, &scan_opts, &scan_progress));

    // Show live scan progress on stderr without hijacking the terminal yet.
    while !handle.is_finished() {
        let count = progress.entries.load(Ordering::Relaxed);
        let errs = progress.errors.load(Ordering::Relaxed);
        eprint!(
            "\rScanning {} [{backend_name}]... {count} entries ({errs} errs)",
            target.display()
        );
        thread::sleep(Duration::from_millis(80));
    }
    eprint!("\r{}\r", " ".repeat(80));

    handle.join().expect("scanner thread panicked")
}

fn setup_terminal() -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    Terminal::new(CrosstermBackend::new(stdout))
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        SetCursorStyle::DefaultUserShape,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(err) => {
            eprintln!("dskra: {err}");
            std::process::exit(2);
        }
    };

    let opts = ScanOptions {
        one_fs: args.one_fs,
        skip_virtual: args.skip_virtual,
    };

    let is_snapshot = args.load_path.is_some();
    let (target, root, stats) = if let Some(load_path) = args.load_path {
        let snap = match Snapshot::load_from(&load_path) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("dskra: failed to load snapshot '{}': {err}", load_path.display());
                std::process::exit(1);
            }
        };
        (snap.root_path, snap.root, snap.stats)
    } else {
        let target = match std::fs::canonicalize(&args.path) {
            Ok(p) => p,
            Err(err) => {
                eprintln!("dskra: cannot access '{}': {err}", args.path.display());
                std::process::exit(1);
            }
        };
        let (root, stats) = match run_scan_with_progress(&target, &opts) {
            Ok(res) => res,
            Err(err) => {
                eprintln!("dskra: scan failed: {err}");
                std::process::exit(1);
            }
        };
        if let Some(save_path) = args.save_path {
            let snap = Snapshot {
                version: 1,
                root_path: target.clone(),
                stats: stats.clone(),
                root: root.clone(),
            };
            if let Err(err) = snap.save_to(&save_path) {
                eprintln!("dskra: failed to save snapshot '{}': {err}", save_path.display());
                std::process::exit(1);
            }
            println!(
                "Saved snapshot to {} ({} files, {} dirs, {} backend, {:.2}s)",
                save_path.display(),
                stats.files,
                stats.dirs,
                stats.backend,
                stats.elapsed_ms as f64 / 1000.0
            );
            return;
        }
        (target, root, stats)
    };

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));

    let mut terminal = match setup_terminal() {
        Ok(t) => t,
        Err(err) => {
            eprintln!("dskra: terminal init failed: {err}");
            std::process::exit(1);
        }
    };

    let mut app = App::new(target, root, stats, opts);
    app.is_snapshot = is_snapshot;
    let run_res = run_event_loop(&mut terminal, &mut app);
    restore_terminal();

    if let Err(err) = run_res {
        eprintln!("dskra: {err}");
        std::process::exit(1);
    }
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> io::Result<()> {
    let mut was_searching = false;
    loop {
        if let Some(dir) = app.open_shell_dir.take() {
            restore_terminal();
            let shell = detect_shell();
            println!("[dskra shell: {} — type 'exit' to return]", dir.display());
            let mut cmd = build_shell_command(&shell, &dir);
            let _ = cmd.status();
            enable_raw_mode()?;
            execute!(
                io::stdout(),
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste
            )?;
            terminal.clear()?;
            app.status = Some(format!("Returned from shell ({})", dir.display()));
        }

        if app.rescan_requested {
            app.rescan_requested = false;
            restore_terminal();
            let res = run_scan_with_progress(&app.root_path, &app.scan_opts);
            enable_raw_mode()?;
            execute!(
                io::stdout(),
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste
            )?;
            terminal.clear()?;
            match res {
                Ok((root, stats)) => app.apply_rescan(root, stats),
                Err(err) => app.status = Some(format!("Rescan failed: {err}")),
            }
        }

        if let Some(parent) = app.go_up_root.take() {
            let prev_name = app
                .root_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            restore_terminal();
            let res = run_scan_with_progress(&parent, &app.scan_opts);
            enable_raw_mode()?;
            execute!(
                io::stdout(),
                EnterAlternateScreen,
                EnableMouseCapture,
                EnableBracketedPaste
            )?;
            terminal.clear()?;
            match res {
                Ok((root, stats)) => app.apply_root_change(parent, root, stats, prev_name),
                Err(err) => app.status = Some(format!("Cannot open parent: {err}")),
            }
        }

        if app.searching != was_searching {
            was_searching = app.searching;
            let style = if app.searching {
                SetCursorStyle::BlinkingBar
            } else {
                SetCursorStyle::DefaultUserShape
            };
            let _ = execute!(io::stdout(), style);
        }

        terminal.draw(|f| ui::draw(f, app))?;

        if app.should_quit {
            break;
        }

        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Paste(text) => {
                    if matches!(app.modal, Modal::None) && app.searching {
                        app.search_insert_str(&text);
                    }
                }
                Event::Mouse(mouse) => match app.modal {
                    Modal::Preview { .. } => match mouse.kind {
                        MouseEventKind::ScrollUp => app.preview_scroll(-3),
                        MouseEventKind::ScrollDown => app.preview_scroll(3),
                        MouseEventKind::Down(MouseButton::Right) => app.cancel_modal(),
                        _ => {}
                    },
                    Modal::Help => match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left | MouseButton::Right) => {
                            app.cancel_modal()
                        }
                        _ => {}
                    },
                    Modal::ConfirmDelete { .. } => {}
                    Modal::None => match mouse.kind {
                        MouseEventKind::Moved => {
                            if app.view_mode == app::ViewMode::Treemap {
                                if let Some(idx) = app.hit_test_treemap(mouse.column, mouse.row) {
                                    app.selected = idx;
                                }
                            } else if app.view_mode == app::ViewMode::Roots {
                                app.root_hover = app.hit_test_root(mouse.column, mouse.row);
                            }
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            if app.view_mode == app::ViewMode::Treemap {
                                if let Some(idx) = app.hit_test_treemap(mouse.column, mouse.row) {
                                    app.selected = idx;
                                    app.enter_selected();
                                }
                            } else if app.view_mode == app::ViewMode::Roots {
                                if let Some(idx) = app.hit_test_root(mouse.column, mouse.row) {
                                    app.activate_root_row(idx);
                                }
                            }
                        }
                        MouseEventKind::Down(MouseButton::Right) => {
                            app.go_back();
                        }
                        MouseEventKind::ScrollUp => app.move_up(),
                        MouseEventKind::ScrollDown => app.move_down(),
                        _ => {}
                    },
                },
                Event::Key(key) => {
                    if key.kind != KeyEventKind::Press {
                        continue;
                    }
                    match app.modal {
                        Modal::Help => match key.code {
                            KeyCode::Char('?')
                            | KeyCode::Esc
                            | KeyCode::Char('q')
                            | KeyCode::Enter => app.cancel_modal(),
                            _ => {}
                        },
                        Modal::ConfirmDelete { .. } => match key.code {
                            KeyCode::Char('y') | KeyCode::Char('Y') => app.confirm_delete(),
                            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                                app.cancel_modal()
                            }
                            _ => {}
                        },
                        Modal::Preview { .. } => match key.code {
                            KeyCode::Esc | KeyCode::Char('q') => app.cancel_modal(),
                            KeyCode::Up | KeyCode::Char('k') => app.preview_scroll(-1),
                            KeyCode::Down | KeyCode::Char('j') => app.preview_scroll(1),
                            KeyCode::PageUp => app.preview_scroll(-20),
                            KeyCode::PageDown => app.preview_scroll(20),
                            _ => {}
                        },
                        Modal::None if app.searching => match key.code {
                            KeyCode::Enter => app.search_confirm(),
                            KeyCode::Esc => app.search_cancel(),
                            KeyCode::Left => app.search_cursor_left(),
                            KeyCode::Right => app.search_cursor_right(),
                            KeyCode::Home => app.search_cursor_home(),
                            KeyCode::End => app.search_cursor_end(),
                            KeyCode::Backspace => app.search_pop(),
                            KeyCode::Delete => app.search_delete(),
                            KeyCode::Char(c) => app.search_push(c),
                            _ => {}
                        },
                        Modal::None => match key.code {
                            KeyCode::Char('q') => app.should_quit = true,
                            KeyCode::Esc => {
                                if !app.search_query.is_empty() {
                                    app.search_cancel();
                                } else {
                                    app.should_quit = true;
                                }
                            }
                            KeyCode::Char('/') => app.start_search(),
                            KeyCode::Up => {
                                if app.view_mode == app::ViewMode::Treemap {
                                    app.move_treemap_dir(0, -1);
                                } else {
                                    app.move_up();
                                }
                            }
                            KeyCode::Down => {
                                if app.view_mode == app::ViewMode::Treemap {
                                    app.move_treemap_dir(0, 1);
                                } else {
                                    app.move_down();
                                }
                            }
                            KeyCode::Char('k') => app.move_up(),
                            KeyCode::Char('j') => app.move_down(),
                            KeyCode::Right => {
                                if app.view_mode == app::ViewMode::Treemap {
                                    app.move_treemap_dir(1, 0);
                                } else if app.view_mode == app::ViewMode::Roots {
                                    if let Some(idx) = app.root_hover {
                                        app.activate_root_row(idx);
                                    }
                                } else {
                                    app.enter_selected();
                                }
                            }
                            KeyCode::Left => {
                                if app.view_mode == app::ViewMode::Treemap {
                                    app.move_treemap_dir(-1, 0);
                                } else {
                                    app.go_back();
                                }
                            }
                            KeyCode::Enter | KeyCode::Char('l') => {
                                if app.view_mode == app::ViewMode::Roots {
                                    if let Some(idx) = app.root_hover {
                                        app.activate_root_row(idx);
                                    }
                                } else {
                                    app.enter_selected();
                                }
                            }
                            KeyCode::Char('g') => app.jump_to_search_location(),
                            KeyCode::Backspace | KeyCode::Char('b') => app.go_back(),
                            KeyCode::Char('t') => app.toggle_view(),
                            KeyCode::Char('v') => app.toggle_visual_style(),
                            KeyCode::Char('f') => app.toggle_top_files(),
                            KeyCode::Char('e') => app.toggle_extensions(),
                            KeyCode::Char('o') => app.cycle_sort_mode(),
                            KeyCode::Char('m') => app.toggle_size_mode(),
                            KeyCode::Char('d') | KeyCode::Delete => app.request_delete(),
                            KeyCode::Char('r') => app.rescan_requested = true,
                            KeyCode::Char('w') => app.save_snapshot(),
                            KeyCode::Char('s') => app.request_shell(),
                            KeyCode::Char('c') => app.copy_selected_path(),
                            KeyCode::Char('?') => app.modal = Modal::Help,
                            _ => {}
                        },
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

const KNOWN_SHELLS: &[&str] = &[
    "fish", "zsh", "bash", "nu", "elvish", "xonsh", "ksh", "dash", "ash", "tcsh", "csh", "sh",
];

fn is_known_shell(exe: &std::path::Path) -> bool {
    exe.file_name()
        .and_then(|n| n.to_str())
        .map(|name| KNOWN_SHELLS.contains(&name))
        .unwrap_or(false)
}

fn parse_ppid(stat: &str) -> Option<u32> {
    // Format: "pid (comm) state ppid ..." — comm may contain spaces/parens, so find last ')'.
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse().ok()
}

fn build_shell_command(shell: &str, dir: &std::path::Path) -> Command {
    // Under `sudo dskra`, reopen the shell as the invoking user so prompt, config, and history match.
    if let Ok(sudo_user) = std::env::var("SUDO_USER") {
        if !sudo_user.is_empty() && sudo_user != "root" {
            let mut cmd = Command::new("sudo");
            cmd.args(["-H", "-u", &sudo_user, "--", shell])
                .current_dir(dir);
            return cmd;
        }
    }
    let mut cmd = Command::new(shell);
    cmd.current_dir(dir);
    cmd
}

fn detect_shell() -> String {
    // Walk up ancestor processes (handles `sudo dskra` where direct parent is `sudo`, not `fish`).
    let mut pid = getppid_linux();
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if is_known_shell(&exe) {
                return exe.to_string_lossy().into_owned();
            }
        }
        match std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| parse_ppid(&s))
        {
            Some(next) if next != pid => pid = next,
            _ => break,
        }
    }

    std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
}

fn getppid_linux() -> u32 {
    std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| parse_ppid(&s))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn parses_ppid_from_proc_stat_with_spaces_in_comm() {
        assert_eq!(parse_ppid("1234 (my shell) S 567 1234"), Some(567));
        assert_eq!(parse_ppid("42 (fish) S 10 42"), Some(10));
        assert_eq!(parse_ppid("invalid"), None);
    }

    #[test]
    fn recognizes_known_shells() {
        assert!(is_known_shell(Path::new("/usr/bin/fish")));
        assert!(is_known_shell(Path::new("/bin/zsh")));
        assert!(!is_known_shell(Path::new("/usr/bin/sudo")));
    }
}
