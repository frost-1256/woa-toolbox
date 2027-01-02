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
    $acpiNames = @(Get-Names $acpi)
    $hwPattern = if ($P.hw_pattern) { [string]$P.hw_pattern } else { 'IDP07325|^QCOM0A1B$|^AKAT0001$|^FTSX3680$' }
    $out.acpi_names = $acpiNames
    $out.spacewar = [bool]($acpiNames -match $hwPattern)
    $diskGib = $null
    try {
        if ($offline -and $P.sys_hive -match '^([A-Za-z]):\\') {
            $d = Get-Partition -DriveLetter $Matches[1] -ErrorAction SilentlyContinue | Get-Disk -ErrorAction SilentlyContinue
            if ($d -and $d.Size) { $diskGib = [int64][Math]::Floor($d.Size / 1GB) }
        } elseif (-not $offline) {
            $d = Get-Disk -Number 0 -ErrorAction SilentlyContinue
            if ($d -and $d.Size) { $diskGib = [int64][Math]::Floor($d.Size / 1GB) }
        }
    } catch {}
    $out.disk_gib = $diskGib
    $disabledAcpi = @()
    foreach ($aid in $acpiNames) {
        foreach ($inst in @(Get-Names "$acpi\$aid")) {
            $cf = Get-Dword "$acpi\$aid\$inst" 'ConfigFlags'
            if ($null -ne $cf -and (($cf -band 1) -ne 0)) {
                $disabledAcpi += [ordered]@{ id = $aid; instance = $inst; config_flags = $cf }
            }
        }
    }
    $out.disabled_acpi = @($disabledAcpi | Select-Object -First 24)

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

    $out.wdog_ext_present = [bool](Test-Key "$cs\Control\OSExtensionDatabase\VEN_QCOM&DEV_100B")

    $qt = "$cs\Services\QcTrEE\Parameters"
    $out.qctree = [ordered]@{
        exists = [bool](Test-Key $qt)
        fs_listener = (Get-Dword $qt 'FSListener')
        qsee_log_buffer = (Get-Dword $qt 'QseeLogBuffer')
        register_shm_bridge = (Get-Dword $qt 'RegisterShmBridge')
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
    $wlanPattern = if ($P.wlan_pattern) { [string]$P.wlan_pattern } else { 'Qualcomm|WCN6750|FastConnect' }
    $out.wlan = @(foreach ($n in @(Get-Names $net)) {
        if ($n -notmatch '^\d{4}$') { continue }
        $desc = Get-Text "$net\$n" 'DriverDesc'
        $fw = Get-Text "$net\$n" 'fwVersion'
        if ($desc -match $wlanPattern -or $fw) {
            [ordered]@{ key = $n; desc = $desc; fw_version = $fw; debug_log = (Get-Dword "$net\$n" 'GlobalDebugLogOutput') }
        }
    })

    $out.sleep_study_disabled = Get-Dword "$cs\Control\Power" 'SleepStudyDisabled'
    $out.prevent_device_encryption = Get-Dword "$cs\Control\BitLocker" 'PreventDeviceEncryption'
    $out.hibernate_enabled = Get-Dword "$cs\Control\Power" 'HibernateEnabled'
    $out.hiberboot_enabled = Get-Dword "$cs\Control\Session Manager\Power" 'HiberbootEnabled'
    $out.disable_delete_notify = Get-Dword "$cs\Control\FileSystem" 'DisableDeleteNotify'
    $diskLfRaw = Get-Raw "$cs\Control\Class\{4d36e967-e325-11ce-bfc1-08002be10318}" 'LowerFilters'
    $out.disk_lower_filters = @(if ($diskLfRaw -is [string[]]) {
        $diskLfRaw | Where-Object { $_ }
    } elseif ($diskLfRaw -is [string] -and $diskLfRaw) {
        $diskLfRaw
    })
    $out.epi_sensor_rpc_exists = [bool](Test-Key "$cs\Services\EpiSensorRpc")
    $out.epi_sensor_rpc_auto_attach = if ($out.epi_sensor_rpc_exists) {
        Get-Dword "$cs\Services\EpiSensorRpc\Parameters" 'AutoAttach'
    } else {
        $null
    }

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
        $adspPattern = if ($P.adsp_pattern) { [string]$P.adsp_pattern } else { 'ACPI\QCOM0A1B\*' }
        $adspHit = if ($adspPattern) {
            $all | Where-Object { $_.InstanceId -like $adspPattern } |
                Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
        } else { $null }
        $adsp = if ($adspHit) {
            [ordered]@{
                status = [string]$adspHit.Status
                problem = [string]$adspHit.Problem
                name = $adspHit.FriendlyName
            }
        } else { $null }
        $optInPnp = [ordered]@{}
        if ($P.opt_in_devices) {
            foreach ($od in $P.opt_in_devices) {
                $hit = $all | Where-Object { $_.InstanceId -like $od.match } |
                    Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
                if ($hit) {
                    $optInPnp[$od.id] = [ordered]@{
                        status = [string]$hit.Status
                        problem = [string]$hit.Problem
                        name = $hit.FriendlyName
                    }
                }
            }
        }
        $qupSvcs = if ($P.qup_services) { @($P.qup_services) } else { @('EpiI2c', 'EpiI2cSpb', 'EpiUart', 'EpiGpi', 'EpiSpi') }
        $qup = @(foreach ($svc in $qupSvcs) {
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
        $fpSvc = if ($P.fingerprint -and $P.fingerprint.service) { [string]$P.fingerprint.service } else { 'SpacewarFpWbdi' }
        $fpDll = if ($P.fingerprint -and $P.fingerprint.engine_adapter_dll) { [string]$P.fingerprint.engine_adapter_dll } else { 'SpacewarEngineAdapter.dll' }
        $fpOverlay = if ($P.fingerprint -and $P.fingerprint.overlay_service) { [string]$P.fingerprint.overlay_service } else { 'SpacewarFodOverlay' }
        $fpHit = $all | Where-Object { $_.Service -eq $fpSvc -or $_.InstanceId -like 'ROOT\BIOMETRIC\*' } |
            Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
        $wbio = Get-Service -Name 'WbioSrvc' -ErrorAction SilentlyContinue
        $fod = Get-Service -Name $fpOverlay -ErrorAction SilentlyContinue
        $fingerprint = [ordered]@{
            present = [bool]$fpHit
            status = if ($fpHit) { [string]$fpHit.Status } else { $null }
            problem = if ($fpHit) { [string]$fpHit.Problem } else { $null }
            name = if ($fpHit) { $fpHit.FriendlyName } else { $null }
            version = if ($fpHit) { & $drvVer $fpHit.InstanceId } else { $null }
            engine_adapter = [bool](Test-Path (Join-Path $env:SystemRoot "System32\WinBioPlugIns\$fpDll"))
            wbio_srvc = if ($wbio) { [string]$wbio.Status } else { $null }
            fod_overlay = if ($fod) { [string]$fod.Status } else { $null }
        }
        $classRow = {
            param($d)
            [ordered]@{
                id = $d.InstanceId
                name = $d.FriendlyName
                status = [string]$d.Status
                problem = [string]$d.Problem
                service = [string]$d.Service
                version = & $drvVer $d.InstanceId
            }
        }
        $displayAdapters = @($all | Where-Object { $_.Class -eq 'Display' } | ForEach-Object { & $classRow $_ })
        $netAdapters = @($all | Where-Object {
            $_.Class -eq 'Net' -and $_.InstanceId -notlike 'ROOT\*' -and $_.InstanceId -notlike 'SWD\*' -and $_.InstanceId -notlike 'BTH\*'
        } | Select-Object -First 8 | ForEach-Object { & $classRow $_ })
        $batteries = @($all | Where-Object { $_.Class -eq 'Battery' } | Select-Object -First 4 | ForEach-Object { & $classRow $_ })
        $pnpErrors = @($all | Where-Object {
            [string]$_.Status -eq 'Error' -and [string]$_.Problem -ne 'CM_PROB_DISABLED'
        } | Select-Object -First 12 | ForEach-Object {
            [ordered]@{
                id = $_.InstanceId
                name = $_.FriendlyName
                class = [string]$_.Class
                problem = [string]$_.Problem
            }
        })
        $csInfo = Get-CimInstance Win32_ComputerSystem
        $out.online = [ordered]@{
            cpus = [int64]$csInfo.NumberOfLogicalProcessors
            total_ram_mb = [int64][Math]::Round($csInfo.TotalPhysicalMemory / 1MB)
            pnp = @(foreach ($item in $P.pnp) {
                $hit = $all | Where-Object {
                    ($item.match -and $_.InstanceId -like $item.match) -or
                    ($item.service -and $_.Service -eq $item.service) -or
                    ($item.name_match -and $_.FriendlyName -like $item.name_match)
                } | Sort-Object { [string]$_.Status -ne 'OK' } | Select-Object -First 1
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
            opt_in_pnp = $optInPnp
            qup = $qup
            fingerprint = $fingerprint
            display_adapters = $displayAdapters
            net_adapters = $netAdapters
            batteries = $batteries
            pnp_errors = $pnpErrors
        }
    }
} finally {
    foreach ($m in $mounted) { Dismount-Hive $m }
    if ($copy) { [IO.Directory]::Delete($copy, $true) }
}
ConvertTo-Json -InputObject $out -Depth 8 -Compress
