# Applies a list of typed changes. Every value is read back. Stops at the first error.
$offline = $P.mode -eq 'offline'
$done = New-Object System.Collections.ArrayList
$failure = ''
$mounted = @()
$stamp = $P.stamp
$kinds = @($P.ops | ForEach-Object { $_.op })
$needsSys = [bool]($kinds -match '^(dword|string|import|delete_key)$')
$needsSam = $kinds -contains 'sam_time'
$needsBcd = [bool]($kinds -match '^bcd_')
$sysRoot = if ($offline) { $SysMount } else { 'SYSTEM' }

function Set-Value([string]$Path, [string]$Name, $Value, [string]$Kind, [bool]$Create) {
    # OpenSubKey, never New-Item -Force: that cmdlet deletes an existing key with everything in it.
    $key = $Hklm.OpenSubKey($Path, $true)
    if (-not $key) {
        if (-not $Create) { throw "Registry key not found: HKLM\$Path" }
        $key = $Hklm.CreateSubKey($Path)
    }
    try { $key.SetValue($Name, $Value, $Kind) } finally { $key.Dispose() }
}

function Assert-Same($Want, $Have, [string]$What) {
    if ("$Want" -cne "$Have") { throw "Read-back failed: $What (expected $Want, found $Have)" }
}

function Backup-File([string]$File) {
    if ([IO.File]::Exists($File)) {
        $target = "$File.bak-$stamp"
        [IO.File]::Copy($File, $target, $false)
        $null = $done.Add("backup: $target")
    }
}

function Invoke-Bcd([string[]]$Arguments) {
    $base = if ($offline) { @('/store', $P.bcd_store) } else { @() }
    Invoke-Tool 'bcdedit.exe' ($base + $Arguments)
}
$bcdEntry = if ($offline) { '{default}' } else { '{current}' }

try {
    if (-not $offline) {
        $acpi = @(Get-Names 'SYSTEM\CurrentControlSet\Enum\ACPI')
        $hwPattern = if ($P.hw_pattern) { [string]$P.hw_pattern } else { 'IDP07325|^QCOM0A1B$|^AKAT0001$|^FTSX3680$' }
        $devName = if ($P.device_name) { [string]$P.device_name } else { 'Nothing Phone (1)' }
        if (-not [bool]($acpi -match $hwPattern)) {
            throw "This Windows is not running on a $devName. Nothing was changed."
        }
    }
    if ($offline -and $needsBcd -and -not $P.bcd_store) { throw 'The ESP drive is required to change the BCD.' }

    # Backups first.
    if ($offline) {
        if ($needsSys) { Backup-File $P.sys_hive }
        if ($needsSam) { Backup-File $P.sam_hive }
        if ($needsBcd) { Backup-File $P.bcd_store }
    } elseif ($needsSys -or $needsBcd) {
        $dir = Join-Path $env:ProgramData "WoAToolbox\backup-$stamp"
        $null = [IO.Directory]::CreateDirectory($dir)
        $paths = @($P.ops | Where-Object { $_.op -match '^(dword|string|delete_key)$' } | ForEach-Object { $_.path }) + @($P.online_backup_keys)
        $i = 0
        foreach ($path in ($paths | Where-Object { $_ } | Select-Object -Unique)) {
            if (Test-Key "SYSTEM\$path") {
                $i++
                $r = Invoke-Tool 'reg.exe' @('export', "HKLM\SYSTEM\$path", (Join-Path $dir ('{0:D2}.reg' -f $i)), '/y')
                if ($r.Code -ne 0) { throw "Backup of HKLM\SYSTEM\$path failed: $($r.Text)" }
            }
        }
        if ($needsBcd) {
            $r = Invoke-Tool 'bcdedit.exe' @('/export', (Join-Path $dir 'BCD'))
            if ($r.Code -ne 0) { throw "Backup of the BCD failed: $($r.Text)" }
        }
        $null = $done.Add("backup: $dir")
    }

    if ($offline -and $needsSys) {
        Mount-Hive $SysMount $P.sys_hive
        $mounted += $SysMount
        if ((Get-ControlSet $SysMount) -ne $P.control_set) { throw 'The default control set changed. Run the diagnosis again.' }
    }
    if ($needsSam) {
        if (-not $offline) { throw 'SAM can only be repaired offline.' }
        Mount-Hive $SamMount $P.sam_hive
        $mounted += $SamMount
    }

    foreach ($op in $P.ops) {
        switch ($op.op) {
            'dword' {
                $path = "$sysRoot\$($op.path)"
                $value = [BitConverter]::ToInt32([BitConverter]::GetBytes([uint32]$op.value), 0)
                Set-Value $path $op.name $value 'DWord' ([bool]$op.create)
                Assert-Same $op.value (Get-Dword $path $op.name) "$path\$($op.name)"
            }
            'string' {
                $path = "$sysRoot\$($op.path)"
                Set-Value $path $op.name ([string]$op.value) 'String' $false
                Assert-Same $op.value (Get-Text $path $op.name) "$path\$($op.name)"
            }
            'delete_key' {
                $path = "$sysRoot\$($op.path)"
                if (Test-Key $path) {
                    $Hklm.DeleteSubKeyTree($path, $false)
                }
                if (Test-Key $path) { throw "Read-back failed: key still exists HKLM\$path" }
            }
            'import' {
                $file = Join-Path ([IO.Path]::GetTempPath()) ('woa_' + [guid]::NewGuid().ToString('N') + '.reg')
                try {
                    [IO.File]::WriteAllText($file, $op.text, [Text.Encoding]::Unicode)
                    $r = Invoke-Tool 'reg.exe' @('import', $file)
                } finally { [IO.File]::Delete($file) }
                if ($r.Code -ne 0) { throw "reg import of $($op.file) failed: $($r.Text)" }
            }
            'sam_time' {
                $path = "$SamMount\$($op.path)"
                $f = Get-Raw $path 'F'
                if (-not ($f -is [byte[]]) -or $f.Length -lt 0x20) { throw "Unexpected account data: $($op.path)" }
                if ([BitConverter]::ToInt64($f, 0x18) -eq 0) {
                    $time = [BitConverter]::GetBytes([DateTime]::UtcNow.ToFileTimeUtc())
                    [Array]::Copy($time, 0, $f, 0x18, 8)
                    Set-Value $path 'F' $f 'Binary' $false
                    Assert-Same (ConvertTo-Hex $f) (Get-Hex $path 'F') $path
                }
            }
            'bcd_set' {
                $r = Invoke-Bcd @('/set', $bcdEntry, $op.name, $op.value)
                if ($r.Code -ne 0) { throw "bcdedit /set $($op.name) failed: $($r.Text)" }
            }
            'bcd_delete' {
                $null = Invoke-Bcd @('/deletevalue', $bcdEntry, $op.name)
                $r = Invoke-Bcd @('/enum', $bcdEntry)
                if ($r.Code -ne 0 -or $r.Text -match "(?m)^$($op.name)\s") { throw "bcdedit could not remove $($op.name)" }
            }
            'write_text' {
                Backup-File $op.path
                $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($op.path))
                # GetPrivateProfileString does not understand a UTF-8 BOM.
                [IO.File]::WriteAllText($op.path, $op.text, (New-Object System.Text.UTF8Encoding $false))
                Assert-Same $op.text ([IO.File]::ReadAllText($op.path)) $op.path
            }
            'grant_app_packages' {
                $r = Invoke-Tool 'icacls.exe' @($op.path, '/grant', '*S-1-15-2-1:(RX)', '*S-1-15-2-2:(RX)')
                if ($r.Code -ne 0) { throw "icacls failed for $($op.path): $($r.Text)" }
            }
            'force_bind' {
                if ($offline) { throw 'A driver can only be bound on the running phone.' }
                if (-not [IO.File]::Exists($op.inf)) { throw "INF not found on the phone: $($op.inf)" }
                $type = Add-Type -PassThru -Name NewDev -Namespace WoaToolbox -MemberDefinition @'
[DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool UpdateDriverForPlugAndPlayDevicesW(IntPtr hwnd, string hardwareId, string infPath, uint flags, out bool reboot);
'@
                $reboot = $false
                # 1 = INSTALLFLAG_FORCE: also over a driver that Windows ranks higher.
                if (-not $type::UpdateDriverForPlugAndPlayDevicesW([IntPtr]::Zero, $op.hardware_id, $op.inf, 1, [ref]$reboot)) {
                    $code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
                    throw ('UpdateDriverForPlugAndPlayDevicesW failed: 0x{0:X8}' -f $code)
                }
                if ($reboot) { $null = $done.Add('restart required') }
            }
            default { throw "Unknown operation: $($op.op)" }
        }
        $null = $done.Add([string]$op.label)
    }
} catch {
    $failure = $_.Exception.Message
} finally {
    foreach ($m in $mounted) {
        try { Dismount-Hive $m } catch { $failure = ($failure + ' ' + $_.Exception.Message).Trim() }
    }
}
ConvertTo-Json -InputObject ([ordered]@{ done = @($done); error = $failure }) -Depth 4 -Compress
