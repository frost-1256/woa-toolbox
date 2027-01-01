# Reads the state of the Akatsuki Epinephrine GPU driver. Changes nothing.
$offline = $P.mode -eq 'offline'
$win = if ($offline) { $P.win_root } else { "$env:SystemDrive\" }
$out = [ordered]@{ offline = $offline; win_root = $win }
$copy = $null
$mounted = @()

function Get-AllValues([string]$Path) {
    $map = [ordered]@{}
    $key = $Hklm.OpenSubKey($Path)
    if ($key) {
        try {
            foreach ($name in $key.GetValueNames()) {
                $v = $key.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
                if ($v -is [int]) { $map[$name] = [int64][BitConverter]::ToUInt32([BitConverter]::GetBytes($v), 0) }
                elseif ($v -is [byte[]]) { $map[$name] = 'hex:' + $(if ($v.Length) { ConvertTo-Hex $v }) }
                elseif ($v -is [string]) { $map[$name] = $v }
            }
        } finally { $key.Dispose() }
    }
    $map
}

function Read-Tail([string]$File, [int]$Max) {
    if (-not [IO.File]::Exists($File)) { return $null }
    # The driver keeps its logs open.
    $s = New-Object IO.FileStream $File, 'Open', 'Read', 'ReadWrite, Delete'
    try {
        $null = $s.Seek([Math]::Max(0, $s.Length - $Max), 'Begin')
        (New-Object IO.StreamReader $s, ([Text.Encoding]::UTF8)).ReadToEnd()
    } finally { $s.Dispose() }
}

try {
    if ($offline) {
        if (-not [IO.File]::Exists($P.sys_hive)) { throw "Registry hive not found: $($P.sys_hive)" }
        $copy = New-HiveCopy @($P.sys_hive)
        Mount-Hive $SysMount (Join-Path $copy ([IO.Path]::GetFileName($P.sys_hive)))
        $mounted += $SysMount
        $out.control_set = Get-ControlSet $SysMount
        $cs = "$SysMount\$($out.control_set)"
    } else {
        $out.control_set = 'CurrentControlSet'
        $cs = 'SYSTEM\CurrentControlSet'
    }
    $service = "$cs\Services\Epinephrine"
    $acpiNames = @(Get-Names "$cs\Enum\ACPI")
    $hwPattern = if ($P.hw_pattern) { [string]$P.hw_pattern } else { 'IDP07325|^QCOM0A1B$|^AKAT0001$|^FTSX3680$' }
    $resolvedInstance = [string]$P.instance
    if (-not (Test-Key "$cs\Enum\$resolvedInstance")) {
        $akatId = $acpiNames | Where-Object { $_ -match 'AKAT' } | Select-Object -First 1
        if ($akatId) {
            $sub = @(Get-Names "$cs\Enum\ACPI\$akatId") | Select-Object -First 1
            if ($sub) { $resolvedInstance = "ACPI\$akatId\$sub" }
        }
    }
    $device = "$cs\Enum\$resolvedInstance"
    $out.resolved_instance = $resolvedInstance
    $out.spacewar = [bool]($acpiNames -match $hwPattern)
    $out.service_exists = [bool](Test-Key $service)
    $out.device_exists = [bool](Test-Key $device)
    $out.service = Get-AllValues $service
    $out.boot_state = Get-AllValues "$service\BootState"
    $out.parameters = Get-AllValues "$device\Device Parameters"
    $out.diag = Get-AllValues "$device\Device Parameters\EpiDiag"

    $driver = [ordered]@{ version = $null; inf = $null; status = $null; problem = $null; name = $null }
    $class = Get-Text $device 'Driver'
    if ($class) {
        $driver.version = Get-Text "$cs\Control\Class\$class" 'DriverVersion'
        $driver.inf = Get-Text "$cs\Control\Class\$class" 'InfPath'
        $driver.name = Get-Text "$cs\Control\Class\$class" 'DriverDesc'
    }
    if (-not $offline) {
        $pnp = Get-PnpDevice -InstanceId $resolvedInstance -ErrorAction SilentlyContinue
        if ($pnp) { $driver.status = [string]$pnp.Status; $driver.problem = [string]$pnp.Problem; $driver.name = $pnp.FriendlyName }
    }
    $out.driver = $driver

    # Driver packages in the store that could be bound by force.
    $store = Join-Path $win 'Windows\System32\DriverStore\FileRepository'
    $out.packages = @(if ([IO.Directory]::Exists($store)) {
        foreach ($dir in [IO.Directory]::GetDirectories($store, 'epinephrine*')) {
            foreach ($inf in [IO.Directory]::GetFiles($dir, '*.inf')) {
                $text = [IO.File]::ReadAllText($inf)
                if ($text -match '(?im)^\s*DriverVer\s*=\s*[^,\r\n]+,\s*([\d.]+)') { [ordered]@{ inf = $inf; version = $Matches[1] } }
            }
        }
    })

    $out.files = @(foreach ($rel in $P.files) {
        $file = New-Object IO.FileInfo (Join-Path $win $rel)
        [ordered]@{ path = $rel; size = $(if ($file.Exists) { $file.Length } else { $null }) }
    })
    $out.acl = @(foreach ($rel in $P.acl_files) {
        $file = Join-Path $win $rel
        $rules = @()
        $exists = [IO.File]::Exists($file)
        if ($exists) {
            $rules = @(foreach ($rule in (Get-Acl -LiteralPath $file).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
                [ordered]@{
                    sid = $rule.IdentityReference.Value
                    allow = ([string]$rule.AccessControlType -eq 'Allow')
                    rights = [int64][BitConverter]::ToUInt32([BitConverter]::GetBytes([int]$rule.FileSystemRights), 0)
                }
            })
        }
        [ordered]@{ path = $rel; exists = $exists; rules = $rules }
    })

    $data = Join-Path $win 'ProgramData\Epinephrine'
    $cfg = Join-Path $data 'umd.cfg'
    $out.umd_cfg = $(if ([IO.File]::Exists($cfg)) { [IO.File]::ReadAllText($cfg) } else { $null })
    $out.umd_log = Read-Tail (Join-Path $data 'umd.log') $P.tail_bytes
    $out.umd_vk_log = Read-Tail (Join-Path $data 'umd_vk.log') $P.tail_bytes
} finally {
    foreach ($m in $mounted) { Dismount-Hive $m }
    if ($copy) { [IO.Directory]::Delete($copy, $true) }
}
ConvertTo-Json -InputObject $out -Depth 8 -Compress
