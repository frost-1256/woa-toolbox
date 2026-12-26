param([string]$Json)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$P = $Json | ConvertFrom-Json
$Hklm = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
$SysMount = 'WOA_TB_SYS'
$SamMount = 'WOA_TB_SAM'

# Runs a console program. Under 'Stop', Windows PowerShell 5.1 would turn its stderr into an exception.
function Invoke-Tool([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $text = (& $Exe @Arguments 2>&1 | ForEach-Object { "$_" }) -join "`n"
    [pscustomobject]@{ Code = $LASTEXITCODE; Text = $text }
}

# The readers below return an explicit $null: 'no output' would become {} in the JSON of PowerShell 5.1.
function Test-Key([string]$Path) {
    $key = $Hklm.OpenSubKey($Path)
    if ($key) { $key.Dispose() }
    [bool]$key
}

function Get-Names([string]$Path) {
    $key = $Hklm.OpenSubKey($Path)
    if ($key) { try { $key.GetSubKeyNames() } finally { $key.Dispose() } }
}

function Get-Raw([string]$Path, [string]$Name) {
    $key = $Hklm.OpenSubKey($Path)
    if ($key) { try { , $key.GetValue($Name, $null, 'DoNotExpandEnvironmentNames') } finally { $key.Dispose() } }
}

function Get-Dword([string]$Path, [string]$Name) {
    $v = Get-Raw $Path $Name
    if ($v -is [int]) { [int64][BitConverter]::ToUInt32([BitConverter]::GetBytes($v), 0) } else { $null }
}

function Get-Text([string]$Path, [string]$Name) {
    $v = Get-Raw $Path $Name
    if ($v -is [string]) { $v } else { $null }
}

function ConvertTo-Hex([byte[]]$Bytes) { [BitConverter]::ToString($Bytes).Replace('-', '').ToLowerInvariant() }

function Get-Hex([string]$Path, [string]$Name) {
    $v = Get-Raw $Path $Name
    if ($v -is [byte[]] -and $v.Length -gt 0) { ConvertTo-Hex $v } else { $null }
}

function Mount-Hive([string]$Name, [string]$File) {
    if (-not [IO.File]::Exists($File)) { throw "Registry hive not found: $File" }
    if (Test-Key $Name) { $null = Invoke-Tool 'reg.exe' @('unload', "HKLM\$Name") }
    $r = Invoke-Tool 'reg.exe' @('load', "HKLM\$Name", $File)
    if ($r.Code -ne 0) { throw "Cannot load $File (administrator rights are required): $($r.Text)" }
}

function Dismount-Hive([string]$Name) {
    foreach ($i in 1..12) {
        [GC]::Collect()
        [GC]::WaitForPendingFinalizers()
        if (-not (Test-Key $Name)) { return }
        if ((Invoke-Tool 'reg.exe' @('unload', "HKLM\$Name")).Code -eq 0) { return }
        Start-Sleep -Milliseconds 300
    }
    throw "HKLM\$Name could not be unloaded. Do not unplug the phone; close programs that use the registry and retry."
}

# Copies hives and their logs to a folder that only administrators can open, so that reading never changes
# the disk of the phone.
function New-HiveCopy([string[]]$Files) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) ('woa_hive_' + [guid]::NewGuid().ToString('N'))
    $null = [IO.Directory]::CreateDirectory($dir)
    $r = Invoke-Tool 'icacls.exe' @($dir, '/inheritance:r', '/grant:r', '*S-1-5-32-544:(OI)(CI)F', '*S-1-5-18:(OI)(CI)F')
    if ($r.Code -ne 0) { throw "Cannot protect ${dir}: $($r.Text)" }
    foreach ($file in $Files) {
        foreach ($suffix in '', '.LOG1', '.LOG2') {
            if ([IO.File]::Exists($file + $suffix)) {
                [IO.File]::Copy($file + $suffix, (Join-Path $dir ([IO.Path]::GetFileName($file) + $suffix)), $true)
            }
        }
    }
    $dir
}

function Get-ControlSet([string]$Mount) {
    $n = Get-Dword "$Mount\Select" 'Default'
    if (-not $n) { throw 'The SYSTEM hive has no default control set.' }
    'ControlSet{0:D3}' -f [int]$n
}
