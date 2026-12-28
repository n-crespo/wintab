# win-tab

A small Alt+Tab replacement for Windows, written in Rust. It shows live window
previews, lets you type to find a window, and uses no CPU while idle.

## Install

```
cargo build --release
```

Copy `target\release\win-tab.exe` somewhere permanent and run it. It takes over
Alt+Tab straight away and gives it back when you quit. To start it with Windows,
right-click the tray icon and tick **Start at login**.

## Use

| Input | Action |
| --- | --- |
| Alt+Tab, Alt+Shift+Tab | Next, previous window. A quick tap switches without showing anything |
| Release Alt, Enter, click | Switch to the selected window |
| Ctrl+Alt+Tab | Stay open after releasing the keys |
| Arrows, Home, End, mouse wheel | Move the selection |
| Type | Filter by window title or program name |
| Delete, middle click, × | Close the window |
| Esc, click outside | Cancel |

`win-tab --quit` stops the running copy.

## Good to know

- **Administrator windows.** Windows hides keystrokes from normal programs while
  an elevated window (such as Task Manager) has focus, so you get the built-in
  Alt+Tab there. Choose **Restart as administrator** in the tray menu to cover
  those too. Turn on **Start at login** while elevated and it will start elevated.
- **Desktops and workspaces.** Only windows on the current virtual desktop are
  listed. The same goes for GlazeWM workspaces, as long as its `hide_method` is
  `cloak` or `hide`. With several monitors, the workspace showing on each one
  counts as current.
- **Windows version.** The blurred background needs Windows 11 22H2 or later.
  Older versions get a solid one.

## How it works

| File | Role |
| --- | --- |
| `hook.rs` | Keyboard hook on its own thread. Forwards keys to the UI thread |
| `tasks.rs` | Lists windows by most recent use, and activates or closes them |
| `overlay.rs` | Switcher state: selection, filter, timers, previews |
| `layout.rs` | Card geometry, with unit tests |
| `render.rs` | Draws the panel with software Direct2D |
| `icons.rs` | Loads icons on a background thread |
| `theme.rs` | Colours from Windows light/dark mode and accent colour |
| `tray.rs`, `autostart.rs` | Tray menu, start at login |

The previews are drawn by the Windows compositor, so they cost this program
nothing. The panel is drawn on the CPU, only when something changes, which keeps
the graphics driver out of the process. Its bitmap is freed when it closes.
