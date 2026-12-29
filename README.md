# wintab

A small Alt+Tab replacement for Windows, written in Rust. It shows live window
previews or app icons in a macOS-style panel, and uses no CPU while idle.

![wintab showing four open windows](assets/screenshot.png)

## Install

With Rust and [just](https://github.com/casey/just) installed:

```
just install
```

This installs to `~\.cargo\bin`, adds a Start Menu shortcut and starts wintab.
Run it again to update. `just uninstall` removes everything.

To start wintab with Windows, tick **Start at login** in the tray menu.

To show app icons instead of previews, set `WINDOW_PREVIEWS` to `false` in
`src/config.rs` and run `just install` again.

## Use

| Input | Action |
| --- | --- |
| Alt+Tab, Alt+Shift+Tab | Next, previous window. A quick tap switches without showing the panel |
| Release Alt, Enter, click | Switch to the selected window |
| Ctrl+Alt+Tab | Stay open after releasing the keys |
| Arrows, Home, End, mouse wheel | Move the selection |
| Delete | Close the selected window |
| Middle click, × | Close the window under the mouse |
| Esc, click outside | Cancel |

## Good to know

- **Administrator windows.** While one has focus, you get the built-in Alt+Tab.
  To cover those too, choose **Restart as administrator** in the tray menu. Tick
  **Start at login** after that to always start elevated.
- **Updating while elevated.** Quit wintab from the tray before `just install`.
- **Workspaces.** Only windows on the current virtual desktop or GlazeWM
  workspace are listed. GlazeWM's `hide_method` must be `cloak` or `hide`.
  With GlazeWM, windows appear in its layout order, otherwise most recent first.
- **Windows version.** The blurred background and shadow need Windows 11.
