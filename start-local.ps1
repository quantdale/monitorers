[CmdletBinding()]
param(
    [switch]$Install,
    [switch]$Build,
    [switch]$Dev,
    [switch]$Check,
    [switch]$Shortcut,
    [switch]$DesktopShortcut
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RepoRoot = $PSScriptRoot
$AppDir = Join-Path $RepoRoot 'sys-monitor-tauri'
$ReleaseExe = Join-Path $AppDir 'src-tauri\target\release\sys-monitor-tauri.exe'
$InstallDir = Join-Path $env:LOCALAPPDATA 'Monitorers'
$InstallExe = Join-Path $InstallDir 'sys-monitor-tauri.exe'
$ShortcutPath = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\Monitorers.lnk'
$DesktopShortcutPath = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Monitorers.lnk'

function Invoke-Checked {
    param(
        [Parameter(Mandatory)][string]$Command,
        [string[]]$Arguments = @(),
        [string]$WorkingDirectory = $RepoRoot
    )
    Push-Location $WorkingDirectory
    try {
        & $Command @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "Command failed with exit code ${LASTEXITCODE}: $Command $($Arguments -join ' ')"
        }
    } finally {
        Pop-Location
    }
}

function Invoke-ReleaseBuild {
    Write-Host 'Building frontend and Tauri release binary...'
    Invoke-Checked -Command 'npm' -Arguments @('run', 'build') -WorkingDirectory $AppDir
    Invoke-Checked -Command 'npm' -Arguments @('run', 'tauri', '--', 'build', '--no-bundle') -WorkingDirectory $AppDir
}

function Test-ReleaseBuildStale {
    if (-not (Test-Path -LiteralPath $ReleaseExe)) {
        return $true
    }
    $exeTime = (Get-Item -LiteralPath $ReleaseExe).LastWriteTimeUtc

    $watchDirs = @(
        (Join-Path $AppDir 'src'),
        (Join-Path $AppDir 'src-tauri\src'),
        (Join-Path $AppDir 'src-tauri\capabilities'),
        (Join-Path $AppDir 'src-tauri\icons')
    )
    $watchFiles = @(
        (Join-Path $AppDir 'src-tauri\Cargo.toml'),
        (Join-Path $AppDir 'src-tauri\Cargo.lock'),
        (Join-Path $AppDir 'src-tauri\tauri.conf.json'),
        (Join-Path $AppDir 'src-tauri\build.rs'),
        (Join-Path $AppDir 'package.json'),
        (Join-Path $AppDir 'index.html'),
        (Join-Path $AppDir 'vite.config.ts')
    )

    foreach ($dir in $watchDirs) {
        if (Test-Path -LiteralPath $dir) {
            $newest = Get-ChildItem -LiteralPath $dir -Recurse -File |
                Sort-Object -Property LastWriteTimeUtc -Descending |
                Select-Object -First 1
            if ($null -ne $newest -and $newest.LastWriteTimeUtc -gt $exeTime) {
                return $true
            }
        }
    }

    foreach ($file in $watchFiles) {
        if (Test-Path -LiteralPath $file) {
            if ((Get-Item -LiteralPath $file).LastWriteTimeUtc -gt $exeTime) {
                return $true
            }
        }
    }

    return $false
}

function Stop-InstalledInstance {
    $running = @(Get-Process -Name 'sys-monitor-tauri' -ErrorAction SilentlyContinue | Where-Object {
        try {
            $_.Path -and ($_.Path -ieq $InstallExe)
        } catch {
            $false
        }
    })

    foreach ($proc in $running) {
        Write-Host "Stopping running installed instance (PID $($proc.Id))..."
        if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
            $null = $proc.CloseMainWindow()
            $null = $proc.WaitForExit(3000)
        }
        if (-not $proc.HasExited) {
            Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
            $null = $proc.WaitForExit(3000)
        }
    }
}

if ($Check) {
    Invoke-Checked -Command 'node' -Arguments @((Join-Path $AppDir 'scripts\verify.mjs'), 'fast') -WorkingDirectory $AppDir
    exit 0
}

if ($Dev) {
    Invoke-Checked -Command 'npm' -Arguments @('run', 'tauri', '--', 'dev') -WorkingDirectory $AppDir
    exit 0
}

if ($Build -and -not $Install -and -not $Shortcut -and -not $DesktopShortcut) {
    Invoke-ReleaseBuild
    exit 0
}

# Default / -Install / -Shortcut / -DesktopShortcut
if ($Build -or (Test-ReleaseBuildStale)) {
    Invoke-ReleaseBuild
} else {
    Write-Host 'Release binary is up to date.'
}

Stop-InstalledInstance

if (-not (Test-Path -LiteralPath $InstallDir)) {
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
}
Copy-Item -LiteralPath $ReleaseExe -Destination $InstallExe -Force
Write-Host "Installed $InstallExe"

function Set-AppShortcut {
    param(
        [Parameter(Mandatory)][string]$Path,
        [Parameter(Mandatory)][string]$Label
    )
    $shortcutDir = Split-Path -Parent $Path
    if (-not (Test-Path -LiteralPath $shortcutDir)) {
        New-Item -ItemType Directory -Path $shortcutDir -Force | Out-Null
    }
    $wsh = New-Object -ComObject WScript.Shell
    $lnk = $wsh.CreateShortcut($Path)
    $lnk.TargetPath = $InstallExe
    $lnk.WorkingDirectory = $InstallDir
    $lnk.IconLocation = "$InstallExe,0"
    $lnk.Description = 'Monitorers — Windows System Monitor'
    $lnk.Save()
    Write-Host "Updated $Label shortcut: $Path"
}

if ($Shortcut) {
    Set-AppShortcut -Path $ShortcutPath -Label 'Start Menu'
}

if ($DesktopShortcut) {
    Set-AppShortcut -Path $DesktopShortcutPath -Label 'Desktop'
}

Start-Process -FilePath $InstallExe -WorkingDirectory $InstallDir
Write-Host 'Launched Monitorers.'
