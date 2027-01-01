# Exports the registry keys that a Windows reinstall loses, as text. Changes nothing.
$offline = $P.mode -eq 'offline'
$files = [ordered]@{}
$skipped = @()
$copy = $null
$mounted = @()
$dir = Join-Path ([IO.Path]::GetTempPath()) ('woa_cfg_' + [guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($dir)
try {
    if ($offline) {
        if (-not [IO.File]::Exists($P.sys_hive)) { throw "Registry hive not found: $($P.sys_hive)" }
        $copy = New-HiveCopy @($P.sys_hive)
        Mount-Hive $SysMount (Join-Path $copy ([IO.Path]::GetFileName($P.sys_hive)))
        $mounted += $SysMount
        $cs = "$SysMount\$(Get-ControlSet $SysMount)"
    } else {
        $cs = 'SYSTEM\CurrentControlSet'
    }
    $targets = @($P.keys)
    $net = 'Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}'
    $wlanPattern = if ($P.wlan_pattern) { [string]$P.wlan_pattern } else { 'Qualcomm|WCN6750|FastConnect' }
    foreach ($n in @(Get-Names "$cs\$net")) {
        if ($n -match '^\d{4}$' -and ((Get-Text "$cs\$net\$n" 'DriverDesc') -match $wlanPattern -or (Get-Text "$cs\$net\$n" 'fwVersion'))) {
            $targets += [pscustomobject]@{ file = 'wlan_net_class.reg'; path = "$net\$n" }
            break
        }
    }
    foreach ($t in $targets) {
        if (-not (Test-Key "$cs\$($t.path)")) { $skipped += $t.file; continue }
        $file = Join-Path $dir $t.file
        $r = Invoke-Tool 'reg.exe' @('export', "HKLM\$cs\$($t.path)", $file, '/y')
        if ($r.Code -ne 0) { throw "reg export of $($t.path) failed: $($r.Text)" }
        # Exports from a mounted hive become portable again.
        $files[$t.file] = [IO.File]::ReadAllText($file).Replace("HKEY_LOCAL_MACHINE\$cs", 'HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet')
    }
    if (-not $offline -or $P.bcd_store) {
        $base = if ($offline) { @('/store', $P.bcd_store) } else { @() }
        $r = Invoke-Tool 'bcdedit.exe' ($base + @('/enum', 'all'))
        if ($r.Code -eq 0) { $files['bcd_enum.txt'] = $r.Text } else { $skipped += 'bcd_enum.txt' }
    }
    if (-not $offline) {
        $r = Invoke-Tool 'pnputil.exe' @('/enum-drivers')
        if ($r.Code -eq 0) { $files['pnputil_drivers.txt'] = $r.Text } else { $skipped += 'pnputil_drivers.txt' }
    }
} finally {
    foreach ($m in $mounted) { Dismount-Hive $m }
    if ($copy) { [IO.Directory]::Delete($copy, $true) }
    [IO.Directory]::Delete($dir, $true)
}
ConvertTo-Json -InputObject ([ordered]@{ files = $files; skipped = @($skipped) }) -Depth 4 -Compress
