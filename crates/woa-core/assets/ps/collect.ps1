# Reads the facts the doctor needs. Decides nothing and changes nothing.
$offline = $P.mode -eq 'offline'
$out = [ordered]@{ offline = $offline }
$copy = $null
$mounted = @()
try {
    if ($offline) {
        $hives = @($P.sys_hive)
        $hasSam = [IO.File]::Exists($P.sam_hive)
        if (-not [IO.File]::Exists($P.sys_hive)) { throw "Registry hive not found: $($P.sys_hive)" }
        if ($hasSam) { $hives += $P.sam_hive }
        $copy = New-HiveCopy $hives
        Mount-Hive $SysMount (Join-Path $copy ([IO.Path]::GetFileName($P.sys_hive)))
        $mounted += $SysMount
        $root = $SysMount
        $out.control_set = Get-ControlSet $SysMount
    } else {
        $root = 'SYSTEM'
        $out.control_set = 'CurrentControlSet'
    }
    $cs = "$root\$($out.control_set)"

    # Boot configuration. Offline without an ESP this stays empty: bcdedit without /store would read this PC.
    $bcd = [ordered]@{ available = $false; text = ''; error = '' }
    if ($offline -and -not $P.bcd_store) {
        $bcd.error = 'no_esp'
    } elseif (-not $offline -and -not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        # bcdedit would only say that "the specified entry type is invalid".
        $bcd.error = 'not_admin'
    } else {
        $arguments = if ($offline) { @('/store', $P.bcd_store, '/enum', '{default}') } else { @('/enum', '{current}') }
        $r = Invoke-Tool 'bcdedit.exe' $arguments
        if ($r.Code -eq 0) { $bcd.available = $true; $bcd.text = $r.Text } else { $bcd.error = $r.Text }
    }
    $out.bcd = $bcd

    $acpi = "$cs\Enum\ACPI"
    $out.spacewar = [bool](@(Get-Names $acpi) -match 'IDP07325|^QCOM0A1B$|^AKAT0001$|^FTSX3680$')

    $out.devices = @(foreach ($id in $P.devices) {
        $names = @(Get-Names "$acpi\$id")
        [ordered]@{
            id = $id
            present = [bool](Test-Key "$acpi\$id")
            instances = @(foreach ($n in $names) {
                [ordered]@{ id = $n; config_flags = (Get-Dword "$acpi\$id\$n" 'ConfigFlags') }
            })
        }
    })

    $services = [ordered]@{}
    foreach ($name in $P.services) { $services[$name] = Get-Dword "$cs\Services\$name" 'Start' }
    $out.services = $services

    $qt = "$cs\Services\QcTrEE\Parameters"
    $out.qctree = [ordered]@{
        exists = [bool](Test-Key $qt)
        fs_listener = (Get-Dword $qt 'FSListener')
        qsee_log_buffer = (Get-Dword $qt 'QseeLogBuffer')
        secure_services = @(foreach ($n in @(Get-Names "$qt\SecureServices")) {
            [ordered]@{ guid = $n; enabled = (Get-Dword "$qt\SecureServices\$n" 'Enabled') }
        })
    }

    $out.subsystems = @(foreach ($item in $P.subsystems) {
        $names = @(Get-Names "$acpi\$($item.id)")
        $missing = @()
        if ($names.Count) {
            foreach ($sub in $item.subkeys) {
                if (-not (Test-Key "$acpi\$($item.id)\$($names[0])\Device Parameters\$sub")) { $missing += $sub }
            }
        }
        [ordered]@{ id = $item.id; instance = $(if ($names.Count) { $names[0] } else { $null }); missing = @($missing) }
    })

    $net = "$cs\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}"
    $out.wlan = @(foreach ($n in @(Get-Names $net)) {
        if ($n -notmatch '^\d{4}$') { continue }
        $desc = Get-Text "$net\$n" 'DriverDesc'
        $fw = Get-Text "$net\$n" 'fwVersion'
        if ($desc -match 'Qualcomm|WCN6750|FastConnect' -or $fw) {
            [ordered]@{ key = $n; desc = $desc; fw_version = $fw; debug_log = (Get-Dword "$net\$n" 'GlobalDebugLogOutput') }
        }
    })

    $out.sleep_study_disabled = Get-Dword "$cs\Control\Power" 'SleepStudyDisabled'

    $sysprep = "$root\Setup\Status\SysprepStatus"
    $child = "$root\Setup\Status\ChildCompletion"
    $out.setup = [ordered]@{
        generalization_state = (Get-Dword $sysprep 'GeneralizationState')
        cleanup_state = (Get-Dword $sysprep 'CleanupState')
        in_progress = (Get-Dword "$root\Setup" 'SystemSetupInProgress')
        child_completion_exists = [bool](Test-Key $child)
        child_setup_exe = (Get-Dword $child 'setup.exe')
    }

    if ($offline -and $hasSam) {
        # The hive holds password hashes. Only the time stamp of each account leaves this script.
        $sam = [ordered]@{ error = ''; bases = @() }
        try {
            Mount-Hive $SamMount (Join-Path $copy ([IO.Path]::GetFileName($P.sam_hive)))
            $mounted += $SamMount
            $sam.bases = @(foreach ($base in 'Domains\Account\Users', 'SAM\Domains\Account\Users') {
                $users = @(foreach ($rid in @(Get-Names "$SamMount\$base")) {
                    if ($rid -notmatch '^[0-9A-Fa-f]{8}$') { continue }
                    $f = Get-Raw "$SamMount\$base\$rid" 'F'
                    $time = if ($f -is [byte[]] -and $f.Length -ge 0x20) { ConvertTo-Hex $f[0x18..0x1F] } else { $null }
                    [ordered]@{ rid = $rid; pwd_last_set = $time }
                })
                if ($users.Count) { [ordered]@{ path = $base; users = $users } }
            })
        } catch { $sam.error = $_.Exception.Message }
        $out.sam = $sam
    }

    if (-not $offline) {
        $all = @(Get-PnpDevice -ErrorAction SilentlyContinue)
        $out.online = [ordered]@{
            cpus = [int64](Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors
            pnp = @(foreach ($item in $P.pnp) {
                $hit = $all | Where-Object { $_.InstanceId -like $item.match } |
                    Sort-Object { $_.Status -ne 'OK' } | Select-Object -First 1
                $row = [ordered]@{ key = $item.key; id = $null; status = $null; problem = $null; name = $null; version = $null }
                if ($hit) {
                    $row.id = $hit.InstanceId
                    $row.status = [string]$hit.Status
                    $row.problem = [string]$hit.Problem
                    $row.name = $hit.FriendlyName
                    $row.version = [string](Get-PnpDeviceProperty -InstanceId $hit.InstanceId `
                        -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
                }
                $row
            })
        }
    }
} finally {
    foreach ($m in $mounted) { Dismount-Hive $m }
    if ($copy) { [IO.Directory]::Delete($copy, $true) }
}
ConvertTo-Json -InputObject $out -Depth 8 -Compress
