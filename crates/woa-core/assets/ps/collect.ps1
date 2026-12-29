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
        $drvVer = {
            param([string]$InstanceId)
            $v = (Get-PnpDeviceProperty -InstanceId $InstanceId `
                -KeyName 'DEVPKEY_Device_DriverVersion' -ErrorAction SilentlyContinue).Data
            if ($null -ne $v) { [string]$v } else { $null }
        }
        $adspHit = $all | Where-Object { $_.InstanceId -like 'ACPI\QCOM0A1B\*' } |
            Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
        $adsp = if ($adspHit) {
            [ordered]@{
                status = [string]$adspHit.Status
                problem = [string]$adspHit.Problem
                name = $adspHit.FriendlyName
            }
        } else { $null }
        $qup = @(foreach ($svc in 'EpiI2c', 'EpiI2cSpb', 'EpiUart', 'EpiGpi', 'EpiSpi') {
            $devs = @($all | Where-Object { $_.Service -eq $svc })
            $ok = @($devs | Where-Object { [string]$_.Status -eq 'OK' })
            $disabled = @($devs | Where-Object { [string]$_.Status -ne 'OK' -and [string]$_.Problem -eq 'CM_PROB_DISABLED' })
            $fault = @($devs | Where-Object { [string]$_.Status -ne 'OK' -and [string]$_.Problem -ne 'CM_PROB_DISABLED' })
            $first = if ($ok.Count) { $ok[0] } elseif ($devs.Count) { $devs[0] } else { $null }
            [ordered]@{
                service = $svc
                ok_count = $ok.Count
                disabled_count = $disabled.Count
                fault_count = $fault.Count
                version = if ($first) { & $drvVer $first.InstanceId } else { $null }
            }
        })
        $fpHit = $all | Where-Object { $_.Service -eq 'SpacewarFpWbdi' -or $_.InstanceId -like 'ROOT\BIOMETRIC\*' } |
            Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
        $wbio = Get-Service -Name 'WbioSrvc' -ErrorAction SilentlyContinue
        $fod = Get-Service -Name 'SpacewarFodOverlay' -ErrorAction SilentlyContinue
        $fingerprint = [ordered]@{
            present = [bool]$fpHit
            status = if ($fpHit) { [string]$fpHit.Status } else { $null }
            problem = if ($fpHit) { [string]$fpHit.Problem } else { $null }
            name = if ($fpHit) { $fpHit.FriendlyName } else { $null }
            version = if ($fpHit) { & $drvVer $fpHit.InstanceId } else { $null }
            engine_adapter = [bool](Test-Path (Join-Path $env:SystemRoot 'System32\WinBioPlugIns\SpacewarEngineAdapter.dll'))
            wbio_srvc = if ($wbio) { [string]$wbio.Status } else { $null }
            fod_overlay = if ($fod) { [string]$fod.Status } else { $null }
        }
        $out.online = [ordered]@{
            cpus = [int64](Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors
            pnp = @(foreach ($item in $P.pnp) {
                $hit = $all | Where-Object { $_.InstanceId -like $item.match } |
                    Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
                $row = [ordered]@{ key = $item.key; id = $null; status = $null; problem = $null; name = $null; version = $null }
                if ($hit) {
                    $row.id = $hit.InstanceId
                    $row.status = [string]$hit.Status
                    $row.problem = [string]$hit.Problem
                    $row.name = $hit.FriendlyName
                    $row.version = & $drvVer $hit.InstanceId
                }
                $row
            })
            adsp = $adsp
            qup = $qup
            fingerprint = $fingerprint
        }
    }
} finally {
    foreach ($m in $mounted) { Dismount-Hive $m }
    if ($copy) { [IO.Directory]::Delete($copy, $true) }
}
ConvertTo-Json -InputObject $out -Depth 8 -Compress
