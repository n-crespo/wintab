set windows-shell := ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command"]

# PowerShell 7 sets a module path that breaks Windows PowerShell.
export PSModulePath := ""

root := env('CARGO_INSTALL_ROOT', env('CARGO_HOME', home_directory() + '\.cargo'))
exe := root + '\bin\wintab.exe'
shortcut := env('APPDATA') + '\Microsoft\Windows\Start Menu\Programs\wintab.lnk'

[private]
default:
    @just --list

# Build and install wintab, add a Start Menu shortcut and start it
install: quit
    cargo install --locked --force --path . --root '{{root}}'
    $s = (New-Object -ComObject WScript.Shell).CreateShortcut('{{shortcut}}'); $s.TargetPath = '{{exe}}'; $s.WorkingDirectory = '{{root}}\bin'; $s.Description = 'Alt+Tab replacement'; $s.Save()
    Start-Process '{{exe}}'

# Stop wintab and remove the program, the shortcut and Start at login
uninstall: quit
    cargo run --release --locked -- --no-autostart
    if (Test-Path '{{shortcut}}') { Remove-Item '{{shortcut}}' }
    cargo uninstall wintab --root '{{root}}'

# Stop the running copy. If it runs as administrator, use its tray menu instead
quit:
    cargo run --release --locked -- --quit
