# Remove parley from Windows: everything install.ps1 did, and the keys `parley setup` kept in
# the Windows Credential Manager.
#
#   powershell -ExecutionPolicy Bypass -File uninstall.ps1          keeps your settings file
#   powershell -ExecutionPolicy Bypass -File uninstall.ps1 -Purge   removes it as well

param([switch]$Purge)

$Dest = Join-Path $env:LOCALAPPDATA 'parley'
$Bin = Join-Path $Dest 'bin'
$ConfigDir = Join-Path $env:APPDATA 'parley'
$parley = Join-Path $Bin 'parley.exe'

# Voice mode off everywhere, and the stored keys gone, while the binary is still here.
if (Test-Path $parley) {
    & $parley off *> $null
    foreach ($account in 'elevenlabs', 'anthropic') { & $parley key delete $account *> $null }
    Start-Sleep -Milliseconds 800
}

if (Get-Command claude -ErrorAction SilentlyContinue) {
    claude plugin uninstall parley-spoken@parley *> $null
    claude plugin uninstall parley@parley *> $null
    claude plugin marketplace remove parley *> $null
}

# The parley:// links.
Remove-Item -Recurse -Force 'HKCU:\Software\Classes\parley' -ErrorAction SilentlyContinue

# PATH.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath) {
    $kept = @($userPath -split ';' | Where-Object { $_ -and ($_ -ne $Bin) })
    [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
}

# The install, the state (records, the log, kept sound), and with -Purge the settings.
Remove-Item -Recurse -Force $Dest -ErrorAction SilentlyContinue
if (Test-Path $Dest) {
    Write-Host "Some of $Dest is still in use and was left; close Claude Code and run this again."
}
Write-Host 'parley removed, with the keys kept in the Windows Credential Manager.'
if ($Purge) {
    Remove-Item -Recurse -Force $ConfigDir -ErrorAction SilentlyContinue
    Write-Host 'Your settings were removed too.'
} elseif (Test-Path $ConfigDir) {
    Write-Host "Your settings are still in $ConfigDir (run with -Purge to remove them)."
}
