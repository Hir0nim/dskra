# dskra

Fast terminal disk usage analyzer for Linux, written in Rust (`ratatui` + `crossterm` + `rayon` + `mimalloc`).

Inspired by **WizTree** and **ncdu**, with a hybrid scanner architecture (parallel filesystem walk + pure-Rust read-only `ext4` metadata reader) and multiple interactive views rendered in your terminal's native colors.

## Features

- **Fast hybrid scanner**
  - `parallel-fs`: multithreaded traversal with `rayon` and `mimalloc` allocator (~0.25s for 230k+ files on warm cache).
  - `ext4-raw`: pure-Rust read-only block-device reader (superblock, 64-bit group descriptors, inode table, extents, hardlink deduplication). Auto-selected on readable `ext4` mounts (e.g. under `sudo`) with `-x`.
  - Stays on one filesystem by default (`-x`), skips virtual filesystems (`/proc`, `/sys`, `/dev`, `/run`), counts real disk usage (`st_blocks * 512`) with toggle to apparent size (`st_size`), deduplicates hardlinks by `(dev, ino)`.
- **Multiple views**
  - **`LIST`** — sorted tree list with crisp theme-accented bars (`═─`).
  - **`ROOTS`** *(default visual view under `t`)* — vertical Bézier root tree using Braille canvas (`Marker::Braille`), staggered levels, size-weighted spacing, curve hover highlighting, and clickable `+N` grouping.
  - **`TREEMAP`** (`v` from `ROOTS`) — monochrome rounded/double-bordered treemap with spatial arrow navigation and `+N small items` grouping.
  - **`TOP FILES`** (`f`) — top 200 largest files in the current subtree.
  - **`FILE TYPES`** (`e`) — extension breakdown (`Enter` jumps straight into search for `.<ext>`).
- **Global search & filters** (`/`)
  - Instant search across the full scanned tree (matches relative & full paths, supports cursor editing `←`/`→`/`Home`/`End`/`Delete`, bracketed paste `Ctrl+Shift+V`).
  - Size filters: `>`, `>=`, `<`, `<=` with `B/K/M/G/T` (e.g. `>100M <=1G .log`).
- **Built-in file preview & actions**
  - Built-in text preview modal (first 1 MiB, line numbers, scroll; skips non-regular files like FIFOs/sockets/devices).
  - Permanent delete with confirmation modal (blocked on loaded JSON snapshots and directories containing nested mount points).
  - Shell jump (`s`) detects your actual invoking shell (e.g. `fish`/`zsh`) even under `sudo` and opens it as `$SUDO_USER`.
  - Copy full path (`c`) via `wl-copy` / `xclip` / `xsel` with automatic `OSC 52` fallback.
  - JSON snapshots (`w` in TUI, `--save` / `--load` in CLI).
  - Works with both keyboard and mouse (hover, click, right-click back, scroll).

## Install

### Prebuilt static binary (any Linux distro)

Download `dskra-x86_64-unknown-linux-musl.tar.gz` from [GitHub Releases](https://github.com/Hir0nim/dskra/releases):

```bash
tar -xzf dskra-x86_64-unknown-linux-musl.tar.gz
sudo install -m 755 dskra /usr/local/bin/dskra
```

### Build from source

Requires Rust (`rustc`/`cargo`) and a C compiler (for `mimalloc`):

```bash
git clone https://github.com/Hir0nim/dskra.git
cd dskra
cargo build --release
sudo install -m 755 target/release/dskra /usr/local/bin/dskra
```

Installing into `/usr/local/bin/dskra` makes both `dskra` and `sudo dskra` work cleanly.

## Usage

```bash
dskra                    # scan current directory
sudo dskra /             # scan root filesystem (one-fs by default)
dskra -X /               # cross mount boundaries
dskra --no-skip-virt /   # include /proc, /sys, /dev, /run
dskra --save scan.json / # scan and save JSON snapshot
dskra --load scan.json   # open saved snapshot without rescanning
```

## Keybinds

Press **`?`** inside `dskra` for the full interactive shortcut sheet.

| Key | Action |
| --- | --- |
| `↑↓` / `j` / `k` | Move selection (`↑↓←→` spatial in `TREEMAP`) |
| `Enter` / `l` / Left click | Open directory / preview file / expand `+N` |
| `Backspace` / `b` / Right click | Go back (above `$HOME` requires `sudo`) |
| `/` | Global search (supports `>100M`, `<=1G`, `.ext`) |
| `g` | Locate search / top-file result in its folder |
| `t` | Toggle `LIST` ↔ visual view (`ROOTS` / `TREEMAP`) |
| `v` | Switch visual style (`ROOTS` ↔ `TREEMAP`) |
| `f` | Top 200 largest files |
| `e` | File types / extension stats |
| `o` | Cycle sort (`size` / `name` / `items`) |
| `m` | Toggle size mode (`disk` / `apparent`) |
| `d` / `Delete` | Delete permanently (with confirmation) |
| `r` | Rescan current root |
| `w` | Save JSON snapshot (`dskra-snapshot-<ts>.json`) |
| `s` | Open shell in current directory |
| `c` | Copy full path (`wl-copy`/`xclip`/`xsel`/`OSC 52`) |
| `?` | Open shortcut help modal |
| `q` / `Esc` | Quit / clear search / close modal |

## License

MIT
