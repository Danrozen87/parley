# parley installer for Windows.
#
# Builds the engine from source on this PC, installs it under %LOCALAPPDATA%\parley, puts it
# on your PATH, registers the parley:// links of the control strip, and registers the Claude
# Code plugins. Safe to run again: it replaces the previous install and keeps your settings.
#
#   powershell -ExecutionPolicy Bypass -File install.ps1          install or upgrade
#   powershell -ExecutionPolicy Bypass -File install.ps1 -Test    also run the test suite first
#
# Windows support is new in 2.6.0 and has been checked by the compiler and in CI only, never
# on a Windows PC by a person: docs\windows.md is the checklist for a first run.

param([switch]$Test)

$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot

$Dest = Join-Path $env:LOCALAPPDATA 'parley'
$Bin = Join-Path $Dest 'bin'
$ConfigDir = Join-Path $env:APPDATA 'parley'

function Step($text) { Write-Host "`n==> $text" }
function Note($text) { Write-Host "    note: $text" }
function Fail($text) { Write-Host "`nerror: $text" -ForegroundColor Red; exit 1 }

# ── The toolchain ─────────────────────────────────────────────────────────────────────
# Rust, and the Microsoft C++ build tools that Rust uses to link on Windows.
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    $cargoHome = Join-Path $env:USERPROFILE '.cargo\bin'
    if (Test-Path (Join-Path $cargoHome 'cargo.exe')) { $env:Path = "$cargoHome;$env:Path" }
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail @"
parley is built from source, which needs the Rust toolchain. Install it:
    1. Download and run rustup-init.exe from https://rustup.rs (the default choices are right).
    2. Open a new terminal and run this script again.
"@
}
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$msvc = $null
if (Test-Path $vswhere) {
    $msvc = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
}
if (-not $msvc) {
    Fail @"
Rust on Windows links with Microsoft's C++ build tools, which were not found. Install them:
    1. Download "Build Tools for Visual Studio" from https://visualstudio.microsoft.com/downloads/
       (under "Tools for Visual Studio").
    2. In the installer, tick "Desktop development with C++" and install (about 2 GB).
    3. Open a new terminal and run this script again.
"@
}

# ── Build ─────────────────────────────────────────────────────────────────────────────
Step "Building parley ($(cargo --version))"
Push-Location engine
try {
    cargo build --release --locked
    if ($LASTEXITCODE -ne 0) { Fail 'the build failed (the lines above say why)' }
    if ($Test) {
        Step 'Running the test suite on this PC'
        cargo test --release --locked
        if ($LASTEXITCODE -ne 0) { Fail 'the test suite failed (the lines above say which test)' }
    }
} finally {
    Pop-Location
}
$built = Join-Path $PSScriptRoot 'engine\target\release'

# ── Install ───────────────────────────────────────────────────────────────────────────
Step "Installing to $Dest"
# A listener that is running holds its binary: switch voice mode off everywhere first.
$old = Join-Path $Bin 'parley.exe'
if (Test-Path $old) { & $old off *> $null; Start-Sleep -Milliseconds 800 }
New-Item -ItemType Directory -Force -Path $Dest, $Bin | Out-Null
$new = Join-Path $Dest 'plugin.new'
if (Test-Path $new) { Remove-Item -Recurse -Force $new }
Copy-Item -Recurse plugin $new
New-Item -ItemType Directory -Force -Path (Join-Path $new 'bin') | Out-Null
Copy-Item (Join-Path $built 'parley.exe') (Join-Path $new 'bin\parley.exe')
# Claude Code starts a hook's command as a program, with no shell. The hooks name the binary
# with its .exe, so that it is found however the program is started.
$hooks = Join-Path $new 'hooks\hooks.json'
$text = [IO.File]::ReadAllText($hooks)
[IO.File]::WriteAllText($hooks, $text.Replace('${CLAUDE_PLUGIN_ROOT}/bin/parley"', '${CLAUDE_PLUGIN_ROOT}/bin/parley.exe"'))
$current = Join-Path $Dest 'plugin'
$retired = Join-Path $Dest 'plugin.old'
if (Test-Path $retired) { Remove-Item -Recurse -Force $retired -ErrorAction SilentlyContinue }
if (Test-Path $current) {
    $moved = $false
    for ($i = 0; $i -lt 10 -and -not $moved; $i++) {
        try { Rename-Item $current 'plugin.old'; $moved = $true } catch { Start-Sleep -Milliseconds 500 }
    }
    if (-not $moved) { Fail "$current is in use (a parley process is still running). Close Claude Code and run this script again." }
}
Rename-Item $new 'plugin'
if (Test-Path $retired) { Remove-Item -Recurse -Force $retired -ErrorAction SilentlyContinue }
foreach ($dir in 'plugin-spoken', '.claude-plugin') {
    $there = Join-Path $Dest $dir
    if (Test-Path $there) { Remove-Item -Recurse -Force $there }
    Copy-Item -Recurse $dir $there
}
# The command you run in a terminal, and the launcher the parley:// links start.
# Windows will not overwrite a program that is running (a listener started from a click on
# the strip runs from here), but it will rename one: the old copy steps aside and is
# removed at the next install.
function Replace-Binary($from, $to) {
    Remove-Item -Force "$to.old" -ErrorAction SilentlyContinue
    try {
        Copy-Item -Force $from $to -ErrorAction Stop
    } catch {
        Rename-Item -Force $to ((Split-Path -Leaf $to) + '.old') -ErrorAction Stop
        Copy-Item -Force $from $to
        Note "$(Split-Path -Leaf $to) was running; the old copy was set aside as $(Split-Path -Leaf $to).old"
    }
}
Replace-Binary (Join-Path $built 'parley.exe') (Join-Path $Bin 'parley.exe')
Replace-Binary (Join-Path $built 'parley-open.exe') (Join-Path $Bin 'parley-open.exe')
& (Join-Path $Bin 'parley.exe') version

# ── PATH ──────────────────────────────────────────────────────────────────────────────
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$parts = @($userPath -split ';' | Where-Object { $_ })
if ($parts -notcontains $Bin) {
    [Environment]::SetEnvironmentVariable('Path', (($parts + $Bin) -join ';'), 'User')
    Write-Host "    $Bin was added to your PATH (open a new terminal to use it)"
}
$env:Path = "$Bin;$env:Path"

# ── The click route ───────────────────────────────────────────────────────────────────
# The control strip's labels are parley://switch/... links. Windows hands them to the
# launcher, which passes them to `parley url` without a console window. Per user, no admin.
Step 'Registering parley:// links'
$scheme = 'HKCU:\Software\Classes\parley'
New-Item -Force -Path "$scheme\shell\open\command" | Out-Null
Set-Item -Path $scheme -Value 'URL:Parley'
New-ItemProperty -Force -Path $scheme -Name 'URL Protocol' -Value '' | Out-Null
Set-Item -Path "$scheme\shell\open\command" -Value ('"{0}" "%1"' -f (Join-Path $Bin 'parley-open.exe'))
Write-Host '    a ctrl+click on the strip''s labels works in Windows Terminal (it asks first; see docs\windows.md)'

# ── Claude Code plugins ───────────────────────────────────────────────────────────────
if (Get-Command claude -ErrorAction SilentlyContinue) {
    Step 'Registering the Claude Code plugin'
    claude plugin marketplace add $Dest *> $null
    if ($LASTEXITCODE -ne 0) { claude plugin marketplace update parley *> $null }
    claude plugin install parley@parley *> $null
    claude plugin install parley-spoken@parley *> $null
    if ((claude plugin list 2>$null) -match 'parley') {
        Write-Host '    parley plugin installed'
    } else {
        Note 'could not register the plugin automatically. In Claude Code, run:'
        Note "  /plugin marketplace add $Dest"
        Note '  /plugin install parley@parley'
    }
} else {
    Note "the 'claude' command was not found. After installing Claude Code, run this script again."
}

# ── Settings ──────────────────────────────────────────────────────────────────────────
$config = Join-Path $ConfigDir 'config'
if (-not (Test-Path $config)) {
    New-Item -ItemType Directory -Force -Path $ConfigDir | Out-Null
    Copy-Item config.example $config
    if ([Environment]::UserInteractive -and -not [Console]::IsInputRedirected) {
        & (Join-Path $Bin 'parley.exe') setup
    }
}

Write-Host @"

Done.

  1. In the terminal where you run Claude Code:   parley doctor
     (it checks the microphone switch in Settings > Privacy & security > Microphone)
  2. In Claude Code:                              /parley
  3. Talk. Say "Claude, voice off" when you are done.

Settings: $config
Windows is experimental: parley builds and its tests run in CI there, and it has not yet
been used by a person on a Windows PC. docs\windows.md says what to expect and what the log
says when a step fails; ``parley doctor --report`` writes a file to attach to an issue.
"@
