# deskgrid

Why is Microsoft's virtual desktop experience still shittier than Dexpot's implementation of it
more than 20 years ago, despite having access to AI that can solve Millennium Prize problems? Need
ASI to answer that.

A grid of virtual desktops for Windows 11: instant switching with hotkeys, and a minimap of every
desktop inside the taskbar.

![The minimap in a dark taskbar, zoomed 4x](docs/images/minimap-dark-4x.png)

deskgrid builds on Windows' own virtual desktops. It arranges them in a grid (2 rows of 3 by
default), switches between them without the slide animation, moves, copies and pins windows with
hotkeys, and can show a different wallpaper on each desktop and monitor. It is a single
self-installing exe written in Rust.

The pictures below were recorded in a Windows 11 VM without a GPU. In the GIFs, the top part is
the desktop scaled down and the bottom part is the taskbar around the minimap, zoomed 2x.

## Features

### Instant switching

Ctrl+Alt+arrows move around the grid and Ctrl+Alt+1–6 jump straight to a desktop. There is no
animation, and a key press never waits for the previous switch to finish, so pressing Right three
times quickly lands three desktops on. From key press to the new desktop on screen took about
25 ms (median) in testing. The minimap's outline follows the current desktop.

![Switching around the grid with Ctrl+Alt+arrows](docs/images/switching.gif)

Moving past an edge wraps around within the row or column (this can be turned off). Windows'
Win+Ctrl+Left/Right use the same fast switch. Windows' "Desktop N" popup is hidden, and Win+Ctrl+D
and Win+Ctrl+F4 are taken over so the number of desktops stays in step with the grid. Desktops
that are missing are created when deskgrid starts.

### Minimap in the taskbar

Each cell is one desktop, showing its windows in their real stacking order with their app icons.
The minimap sits next to the tray icons inside the real taskbar, not in a window floating over
it.

- **Click** a cell to switch to that desktop. Click a window to switch and focus it.
- **Drag** a window to another cell to move it to that desktop. Drag it within a cell to move the
  real window on screen, also to another monitor. While you drag only the minimap changes; the
  window moves when you let go.
- **Hover** over a window to see its title.

![Hover for the title, click to switch, drag Paint to desktop 6](docs/images/minimap-mouse.gif)

It is made of shades of the taskbar, so it matches light, dark and see-through taskbars. A
classic grey look or your own colour and opacity are options. It follows the taskbar's height,
including taskbars resized by Windhawk mods.

| Dark taskbar | Light taskbar |
|---|---|
| ![Minimap in a dark taskbar](docs/images/taskbar-dark.png) | ![Minimap in a light taskbar](docs/images/taskbar-light.png) |

Real size: ![Minimap, dark, real size](docs/images/minimap-dark.png)
![Minimap, light, real size](docs/images/minimap-light.png)

With several monitors each cell shows the whole desktop, with the monitors laid out as they
really are and a thin divider between them. The minimap can be on the main taskbar only (default)
or on every taskbar.

### Overview of all desktops

**Win+Tab** opens a full-screen overview of every desktop on every monitor, arranged in the grid
(clear the hotkey in settings to give Win+Tab back to Windows' Task View). Each monitor shows its
own grid with that monitor's windows, over that desktop's wallpaper (deskgrid's when enabled,
otherwise Windows' own). Press Win+Tab again or Esc to close.

- Opens **spread out** (Exposé-style) so overlapping and hidden windows are visible at once, with
  live thumbnails and a caption showing each window's icon and title. Windows without a live
  thumbnail (such as ones started minimized) show an icon card instead.
- **Right-click** anywhere toggles all monitors between spread and real layout.
- **Click** a window to switch to its desktop and focus it, or empty space in a cell to switch to
  that desktop. **Arrow keys** and **Enter** do the same from the keyboard.
- **Drag** a window to any cell on any monitor to move it there while the overview stays open
  (unpinning a pinned window); **Shift+drag** copies it there instead.

![Win+Tab overview: right-click to toggle real layout, drag Settings to desktop 5, click File Explorer on desktop 1](docs/images/overview.gif)

| Spread (default) | Real layout (right-click) |
|---|---|
| ![Overview in spread mode](docs/images/overview-spread.png) | ![Overview in real layout](docs/images/overview-real.png) |

### Send, copy and pin windows

- **Alt+N** sends the focused window to desktop N (and only there). You stay where you are.
- **Alt+Shift+N** copies it to desktop N as well, so it shows on some desktops but not others,
  which Windows can't do by itself.
- **Alt+Shift+0** pins it to every desktop. Alt+N undoes that.
- **Ctrl+Alt+Shift+arrows** switch and take the focused window along.

After a switch the window you last used on that desktop gets the focus.

### Programs come to you

Launching a program that is already running on another desktop normally makes Windows switch to
that desktop. With deskgrid you stay where you are: the window is copied to your desktop and gets
the focus. In the settings, under General, this can be changed to moving the window, or to
Windows' own behaviour. Choosing a window or desktop in the minimap, the overview or Task View
still goes there.

### Wallpapers per desktop and per monitor

A picture for each desktop and each monitor, or one for every desktop or every monitor, with
Fill, Fit, Stretch, Center or Span. deskgrid draws them itself behind the desktop icons and swaps
them together with the switch: the wallpaper changed in the same frame as the windows in 30 of 30
test switches, where Windows' own per-desktop wallpaper arrived 58 to 288 ms later. Off by
default. While it's on, Windows' own per-desktop wallpapers are set aside, and they are put back
when deskgrid quits or is uninstalled.

![Each desktop with its own wallpaper](docs/images/wallpapers.gif)

### Settings window

Everything is set in a settings window: grid size and wrapping, every hotkey (press keys to
record, with a warning for clashes; any hotkey can be cleared), the minimap's look, and the
wallpapers. Open it from the tray icon, or by starting deskgrid again. Settings are stored in
`%APPDATA%\deskgrid\config.toml` and apply as soon as the file is saved, so it can be edited by
hand too.

| | |
|---|---|
| ![Grid settings](docs/images/settings-grid.png) | ![Hotkey settings](docs/images/settings-hotkeys.png) |
| ![Minimap settings](docs/images/settings-minimap.png) | ![Wallpaper settings](docs/images/settings-wallpapers.png) |

### Works with Windhawk

Tested with these Windhawk mods together, at a 34 px taskbar: Taskbar height and icon size,
Disable grouping on the taskbar, Disable taskbar thumbnails, Taskbar Clock Customization and
Taskbar Labels for Windows 11. The minimap adapts when the taskbar's height changes.

### Light on resources

Everything is event-driven: no polling and no timers while idle, and the minimap redraws only
when something changes. Measured idle over 60 seconds: 0 ms of CPU time, about 29 MB of memory
(5 MB private) with the settings window closed. Wallpapers cost nothing when off; when on, each
distinct picture takes 4 bytes per pixel of graphics memory. The exe is about 19 MB and needs no
runtime.

If the minimap makes Explorer crash repeatedly, it switches itself off and says so, while the
hotkeys keep working. It can be turned back on from the tray menu.

## Default hotkeys

All of them can be changed or cleared in the settings. On a 2x3 grid, the digits go up to 6, so
for example Alt+7 stays free for other programs.

| Action | Keys |
|---|---|
| Switch around the grid | Ctrl+Alt+arrows |
| Jump to desktop N | Ctrl+Alt+1–6 |
| Switch and take the focused window along | Ctrl+Alt+Shift+arrows |
| Send the focused window to desktop N | Alt+1–6 |
| Copy the focused window to desktop N | Alt+Shift+1–6 |
| Pin the focused window to every desktop | Alt+Shift+0 |
| Show or hide the overview of all desktops (instead of Task View; clear to give it back) | Win+Tab |
| Windows' switch left / right (now without animation) | Win+Ctrl+Left / Right |
| Windows' new desktop / close desktop (blocked; clear to give them back) | Win+Ctrl+D / Win+Ctrl+F4 |

AltGr is not treated as Ctrl+Alt, so AltGr+digit still types characters on layouts that need it.
Ctrl+Alt+arrows rotate the screen with some Intel graphics drivers; turn that off in the driver's
settings or choose other keys.

## Install and uninstall

1. Download `deskgrid.exe` and double-click it.
2. Windows SmartScreen may warn about an unrecognised app, because the exe isn't signed. Choose
   **More info**, then **Run anyway**.
3. Choose **Install** and confirm the administrator prompt. deskgrid copies itself to Program
   Files, adds a Start menu entry and a task that starts it when you sign in, and starts.

Running a newer exe the same way offers to update; your settings stay. To uninstall, use
**Settings > Apps > Installed apps > deskgrid**. That leaves your settings in place; to remove
them too, run `deskgrid --uninstall --purge`.

Command line:

```
deskgrid                  start, or open the settings if it's running; offers to install
deskgrid --run            start without installing
deskgrid --install        install or update, then start
deskgrid --uninstall      remove everything but the settings
    --purge               remove the settings too
    --quiet               no windows, for scripts
```

## Requirements

- Windows 11 24H2 (build 26100) or later. Tested on build 26300 (26H2).
- deskgrid runs elevated, started at sign-in by a Task Scheduler task with the highest
  privileges, so there is no administrator prompt at every sign-in. Elevation is needed so that the
  hotkeys and window moves also work while an administrator window has the focus: Windows doesn't
  pass those key presses to a program with fewer rights. The files deskgrid reads and writes in
  your profile (settings, log) are accessed with your own rights.

## Building from source

deskgrid is developed on Linux and cross-compiled for Windows with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin). [mise](https://mise.jdx.dev) installs the
pinned Rust toolchain, cargo-xwin and [just](https://just.systems) into the project's `.tools/`
folder (see `mise.toml`); `clang-cl`, `llvm-lib` and `llvm-rc` come from the system's clang and
llvm packages.

```sh
mise install
mise exec -- just build    # target/x86_64-pc-windows-msvc/release/deskgrid.exe
mise exec -- just test     # unit tests of the platform-independent crates, natively on Linux
mise exec -- just check    # clippy, natively and for Windows
mise exec -- just deploy   # build, copy into the Windows test VM and start it there
```

`just deploy` and the other VM commands (`start`, `stop`, `logs`, `restart-explorer`,
`run-elevated`, `example`) drive a local Windows 11 VM through `scripts/vm`, which calls the
author's VM driver (set `WINVM` to its path). `just pictures` renders the minimap to PNG files without Windows, `just overview-pictures` the overview.

## Project layout

| Crate | What it is |
|---|---|
| `crates/core` | Grid moves, hotkeys, copy membership, focus rules, the config file, minimap geometry, wallpaper plans. Platform-independent and unit-tested on Linux. |
| `crates/ipc` | The messages between the app and the taskbar DLL over a named pipe. |
| `crates/app` | `deskgrid.exe`: keyboard hook, desktop switching, window tracking, tray, wallpapers, installer. |
| `crates/tap` | `deskgrid_tap.dll`, loaded into Explorer to put the minimap into the taskbar. Embedded in the exe. |
| `crates/minimap` | How the minimap is drawn and what the mouse does on it, without the taskbar. |
| `crates/tracker` | Which windows the minimap shows, what changed, and where a dragged window goes. |
| `crates/overview` | The overview's geometry and behaviour, without Windows: the grids, how windows are spread out, clicks, drags and arrow keys. |
| `crates/ui` | The settings window, in [Slint](https://slint.dev). |

## Known limitations

- The exe isn't code-signed, so SmartScreen warns on download, and antivirus software may
  distrust a program that loads a DLL into Explorer.
- deskgrid uses Windows' private virtual desktop interfaces and loads its minimap into the
  taskbar through XAML diagnostics. A Windows update can change either. deskgrid checks the
  Windows build and the interfaces at start, and turns the affected features off with a message
  rather than crash.
- Only one program can hook into the taskbar this way, so TranslucentTB and Windhawk's Windows 11
  Taskbar Styler can't be used together with the minimap.
- Task View's desktop thumbnails show Windows' own wallpaper, not deskgrid's. A copied window
  shows in Task View only on the desktop it's on at that moment.
- Windows doesn't say why a window on another desktop gets the focus, so one that takes it by
  itself is copied to your desktop as well. Store apps such as Settings are moved rather than
  copied when launched again: Windows does that itself.
- If the program in the foreground keeps every CPU core busy, very fast key presses can
  occasionally end on the wrong desktop.

## Status

This is personal software, shared for reference. It's built for one PC and one way of working,
and isn't maintained for others: issues and pull requests may go unanswered. Fork it freely.

## Licence

MIT (see [LICENSE](LICENSE)). The settings window uses [Slint](https://slint.dev) under its royalty-free licence, which
asks for the "Made with Slint" badge shown on the General page.
