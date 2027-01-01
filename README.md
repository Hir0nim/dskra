# dskra

**Fast terminal disk usage analyzer for Linux**, built in Rust with `ratatui`, `crossterm`, `rayon`, and `mimalloc`.

Inspired by **WizTree** and **ncdu**, `dskra` scans large directories in fractions of a second, renders everything in your terminal's **native color palette** (so it matches your theme/wallpaper automatically), and lets you explore with either **keyboard or mouse**.

- **Cross-distro:** prebuilt static `musl` binaries run on every Linux distribution (Ubuntu, Debian, Fedora, Arch, Mint, openSUSE, Alpine, etc.) with zero runtime dependencies.
- **Fast:** parallel filesystem walker with `mimalloc` (`~0.24s` for `230k+` files on warm cache) plus a pure-Rust read-only **`ext4` metadata reader** (`ext4-raw`) when running on readable `ext4` partitions (e.g. under `sudo`).
- **Interactive:** 5 views (`LIST`, `ROOTS`, `TREEMAP`, `TOP FILES`, `FILE TYPES`), global search with size filters, built-in text preview modal, shell jump, clipboard copy with `OSC 52` fallback, and safe deletion guards.

---

## Views

Press **`t`** to toggle between `LIST` and your visual view (defaults to `ROOTS`). Press **`v`** inside `ROOTS`/`TREEMAP` to switch styles.

### 1. `LIST` — Clean sorted directory view
- Shows real disk usage (`st_blocks * 512`) or apparent size (`st_size`, toggled with **`m`**).
- Percentage bars drawn with crisp theme-accented double lines (`═══───`).
- Cycle sort order with **`o`**: `size` → `name` → `items`.

### 2. `ROOTS` — Vertical Braille root tree *(default under `t`)*
A terminal-native root graph inspired by real tree roots, drawn with `ratatui`'s `Marker::Braille` canvas (2×4 sub-pixels per cell — works in any terminal, no Kitty/Sixel needed):

```text
                root/  20.3 GiB
                  .::|||||::.
         ..::''       ||        ''::..
    .local/        .cache/         .config/       +26
  7.8 GiB · 38%   4.4 GiB · 21%   3.4 GiB · 17%  1.9 GiB
  ════─────────   ══───────────   ══───────────
```

- **Branch thickness & style scale with size:** heavy triple lines (`≥ 25%`), double lines (`8–25%`), organic waving twigs (`2–8%`), and dashed hairlines (`< 2%` / `+N`).
- **Staggered depths & size-weighted spacing:** prevents overlapping labels even in dense folders.
- **Curve hover & click:** hovering anywhere along a branch (or its label/bar) dims all other paths and highlights the active chain from trunk to node. Click a folder to zoom in, click a file to preview, or click `+N` to open the full `LIST` (pressing `Backspace`/`b`/right-click returns right back to `ROOTS`).

### 3. `TREEMAP` — Monochrome block map (`v` from `ROOTS`)
- Clean `Rounded` borders (`DarkGray`) with a bold `Double` border (`White`) on the active tile — no blinding solid fills.
- Tiny files collapse automatically into a single clickable **`+N small items`** tile (max 24 tiles / `≥ 1%`), so dense folders with hundreds of `.dll`/`.so` files stay readable.
- Supports **spatial arrow navigation** (`↑↓←→` jumps to the neighboring tile in that direction) as well as mouse hover/click.

### 4. `TOP FILES` (`f`)
- Lists the **top 200 largest files** inside the current subtree, sorted descending.
- `Enter` opens the built-in preview modal, **`g`** jumps straight to the file's parent directory with the file highlighted, `f`/`b` returns to where you were.

### 5. `FILE TYPES` (`e`)
- Aggregates total size and file count by extension (`.so`, `.zip`, `.log`, `.dll`, `(no ext)`, etc.).
- Press **`Enter`** on any extension to launch a global search filtered to `.<ext>`.

---

## Global Search & Filters (`/`)

Press **`/`** from any view to search the entire scanned tree (not just the current folder):

- **Full cursor editing:** `←`/`→`, `Home`/`End`, `Delete`, `Backspace` with a native blinking bar cursor (`│`), just like `fish` or a browser.
- **Bracketed paste:** paste copied paths cleanly with `Ctrl+Shift+V` (matches both relative and full paths, trims trailing `/`).
- **Size filters:** combine `>`, `>=`, `<`, `<=` with units `B`, `K`/`KiB`, `M`/`MiB`, `G`/`GiB`, `T`/`TiB`.
  - Examples:
    - `>100M` — everything at least 100 MiB
    - `>100M <=1G .log` — `.log` files between 100 MiB and 1 GiB
    - `steam` — any file or folder whose path contains `steam` (case-insensitive)
- **`Enter`** keeps the filtered results open so you can inspect, preview, copy, or delete them.
- **`g`** jumps to the matching item's real parent directory with it highlighted.
- **`Esc`** clears the filter.

*(Uses a shared path buffer, zero-allocation ASCII matching, and `select_nth_unstable_by` for the top 500 hits — stays snappy even on 200k+ files.)*

---

## How the Hybrid Scanner Works

`dskra` picks the fastest safe backend automatically via `select_scanner()`:

1. **`parallel-fs`** *(default)*:
   - Multithreaded traversal with `rayon` (thread spawning capped at upper levels `depth < 6` to avoid task overhead in deep leaf trees).
   - Uses `mimalloc` as the global allocator to eliminate glibc `malloc` lock contention across threads.
   - Deduplicates hardlinks by `(dev, ino)` **only when `nlink > 1`** (avoids mutex locking on regular files).
   - Stays on one filesystem by default (`-x`) and skips `/proc`, `/sys`, `/dev`, `/run`.
   - Sorts directories inside parallel workers (`sort_unstable_by`) instead of a single-threaded pass at the end.
2. **`ext4-raw`** *(pure Rust, read-only)*:
   - Automatically selected when `-x` is active, the target resides on an `ext4` mount, and the underlying block device is readable (e.g. under `sudo`).
   - Reads the superblock, 64-bit group descriptors, inode table, extent trees (with depth guard), and direct / single-indirect directory blocks directly from disk — no `libext2fs` FFI required.
   - Guards against directory loops with `visited_dirs`.
   - *Note:* `btrfs` / `xfs` / `tmpfs` / unprivileged runs automatically use `parallel-fs`.

---

## Safety & Built-in Guards

- **Permanent deletion confirmation:** `d` / `Delete` always opens a confirmation modal (`y` / `n`). Deletion is permanent (`remove_file` / `remove_dir_all`), not moved to Trash.
- **Snapshot protection:** deletion is disabled when viewing a loaded JSON snapshot (`--load`).
- **Mount-point protection:** `dskra` checks `/proc/mounts` before deleting any directory and refuses to delete directories containing nested mounted filesystems.
- **Safe file preview:** built-in preview reads up to **1 MiB** of regular files only (`is_file()`), so clicking a FIFO, socket, or device never freezes the terminal. Binary files are detected via null bytes in the first 8 KiB.
- **Smart `sudo` boundaries:** pressing `Backspace`/`b`/right-click at the scan root lets you climb up to **`$HOME`** without `sudo`, and prompts to run with `sudo` above `$HOME`. Under `sudo`, you can climb all the way up to `/`.

---

## Installation Guide

### Quick install (one command — any Linux x86_64 distro)

```bash
curl -fsSL https://raw.githubusercontent.com/Hir0nim/dskra/main/install.sh | sh
```

Downloads the latest static `musl` binary, verifies its SHA-256 checksum, installs it to `/usr/local/bin/dskra` (so both `dskra` and `sudo dskra` work), and cleans up temporary files automatically.

**No `sudo`?** Install to `~/.local/bin` instead:

```bash
curl -fsSL https://raw.githubusercontent.com/Hir0nim/dskra/main/install.sh | DSKRA_INSTALL_DIR="$HOME/.local/bin" sh
```

---

### Option 1: Manual prebuilt static binary (any Linux distro)

The release archive contains a statically linked `x86_64-unknown-linux-musl` binary (~1.2 MB stripped) that works on old and new distros alike without `GLIBC` version errors.

1. Download the archive and checksum from **[GitHub Releases](https://github.com/Hir0nim/dskra/releases)**:

```bash
curl -LO https://github.com/Hir0nim/dskra/releases/latest/download/dskra-x86_64-unknown-linux-musl.tar.gz
curl -LO https://github.com/Hir0nim/dskra/releases/latest/download/dskra-x86_64-unknown-linux-musl.tar.gz.sha256
```

2. Verify the checksum:

```bash
sha256sum -c dskra-x86_64-unknown-linux-musl.tar.gz.sha256
```

3. Extract and install:

```bash
tar -xzf dskra-x86_64-unknown-linux-musl.tar.gz
sudo install -m 755 dskra /usr/local/bin/dskra
```

4. *(Optional)* Clean up downloaded files:

```bash
rm -f dskra dskra-x86_64-unknown-linux-musl.tar.gz dskra-x86_64-unknown-linux-musl.tar.gz.sha256 LICENSE README.md
```

**No `sudo` access?** Install into `~/.local/bin` instead (make sure `~/.local/bin` is in your `PATH`):

```bash
mkdir -p ~/.local/bin
install -m 755 dskra ~/.local/bin/dskra
```

> **Note:** `sudo dskra` only works automatically when installed in `/usr/local/bin/dskra`, because `sudo` usually resets `PATH` to `secure_path`.

---

### Option 2: Build from source

Requires Rust (`rustc` / `cargo`) and a C compiler (used by `mimalloc`).

1. Install prerequisites for your distro:

```bash
# Arch Linux
sudo pacman -S rust gcc git

# Debian / Ubuntu
sudo apt update && sudo apt install -y cargo rustc build-essential git

# Fedora
sudo dnf install -y rust cargo gcc git

# Alpine Linux
sudo apk add rust cargo build-base git
```

*(Or install Rust on any distro via [rustup](https://rustup.rs/).)*

2. Clone, build, and install:

```bash
git clone https://github.com/Hir0nim/dskra.git
cd dskra
cargo build --release
sudo install -m 755 target/release/dskra /usr/local/bin/dskra
```

3. *(Optional)* Reclaim build cache space (`target/`):

```bash
cargo clean
```

---

### Verify installation

```bash
which dskra
dskra --help
```

### Update

- **Prebuilt binary:** repeat Option 1 (overwrites `/usr/local/bin/dskra`).
- **From source:**

```bash
cd dskra
git pull
cargo build --release
sudo install -m 755 target/release/dskra /usr/local/bin/dskra
```

### Uninstall

```bash
sudo rm -f /usr/local/bin/dskra
# Or if installed locally:
rm -f ~/.local/bin/dskra
```

---

## CLI Usage

```bash
dskra                      # scan current directory
sudo dskra /               # scan root filesystem (stays on one FS)
dskra -X /                 # cross filesystem mount boundaries
dskra --no-skip-virt /     # do not skip /proc, /sys, /dev, /run
dskra --save scan.json /   # scan PATH, save JSON snapshot, and exit
dskra --load scan.json     # open a saved JSON snapshot without rescanning
dskra --help               # show CLI help
```

---

## Keybinds & Mouse

Press **`?`** inside `dskra` anytime to open the built-in shortcut modal.

### Navigation
| Input | Action |
| --- | --- |
| `↑↓` / `j` / `k` / Scroll | Move selection (`↑↓←→` move spatially in `TREEMAP`) |
| `Enter` / `l` / Left click | Open directory, preview file, or expand `+N` small items |
| `Backspace` / `b` / Right click | Go back (returns to `ROOTS`/`TREEMAP` from `+N`; climbs up to `$HOME` without `sudo`, or `/` with `sudo`) |
| `g` | Jump to the real parent directory of a search or `TOP FILES` result |
| Hover (mouse) | Highlights tile border (`TREEMAP`) or full root path from trunk (`ROOTS`) |

### Views & Modes
| Key | Action |
| --- | --- |
| `t` | Toggle `LIST` ↔ visual view (opens `ROOTS` first) |
| `v` | Switch visual style (`ROOTS` ↔ `TREEMAP`) |
| `f` | Toggle `TOP FILES` (top 200 largest files) |
| `e` | Toggle `FILE TYPES` (extension statistics) |
| `o` | Cycle sort order (`size` → `name` → `items`) |
| `m` | Toggle size mode (`disk` `st_blocks*512` ↔ `apparent` `st_size`) |

### Actions
| Key | Action |
| --- | --- |
| `/` | Global search (supports `>100M`, `<=1G`, `.ext`) |
| `d` / `Delete` | Permanently delete selected item (confirmation modal) |
| `s` | Open your shell in the current directory (`exit` returns to `dskra`) |
| `c` | Copy full path (`wl-copy` → `xclip` → `xsel` → `OSC 52`) |
| `r` | Rescan the current root directory |
| `w` | Save JSON snapshot (`dskra-snapshot-<timestamp>.json`) |
| `?` | Open shortcut help modal |
| `q` / `Esc` | Quit / clear search / close active modal |

---

## Troubleshooting

- **Shell (`s`) under `sudo`:** `dskra` walks `/proc/<pid>/stat` and `/proc/<pid>/exe` to detect the shell you actually launched from (e.g. `fish`, `zsh`, `nu`) instead of blindly reading `$SHELL`. Under `sudo`, it launches that shell via `sudo -H -u $SUDO_USER` so your prompt, config, and history stay intact, and prints a `[dskra shell: <path> — type 'exit' to return]` banner.
- **Copy (`c`) under `sudo` or SSH:** if `wl-copy` / `xclip` / `xsel` fails (for example because `sudo` strips `WAYLAND_DISPLAY`/`DISPLAY`), `dskra` automatically falls back to **`OSC 52`** and sends the path straight to your terminal's clipboard.
- **Blinking bar cursor in search (`/`):** uses `SetCursorStyle::BlinkingBar`. Works cleanly in modern terminals (`kitty`, `foot`, `ghostty`, `wezterm`, `alacritty`, etc.).

---

## License

[MIT](LICENSE)
