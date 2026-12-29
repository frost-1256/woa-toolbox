# Re-resolve the disk and partitions before each change. Use checked CIM instances.
function Get-Gadgets {
    Get-Disk | Where-Object {
        $_.BusType -eq 'USB' -and $_.FriendlyName -match '^(Linux\s+)?File-Stor Gadget(\s+USB Device)?$' -and
        $_.PartitionStyle -eq 'GPT' -and $_.IsBoot -eq $false -and $_.IsSystem -eq $false -and
        !$_.IsOffline -and !$_.IsReadOnly -and $_.Guid
    }
}
function Get-OfflineGadgets {
    Get-Disk | Where-Object {
        $_.BusType -eq 'USB' -and $_.FriendlyName -match '^(Linux\s+)?File-Stor Gadget(\s+USB Device)?$' -and
        $_.IsBoot -eq $false -and $_.IsSystem -eq $false -and $_.IsOffline -eq $true
    }
}
function Get-Layout {
    $disks = @(Get-Gadgets)
    if ($disks.Count -ne 1) { return }
    $disk = $disks[0]
    $parts = @(Get-Partition -DiskNumber $disk.Number)
    if (@($parts | Where-Object { $_.IsBoot -or $_.IsSystem -or $_.DriveLetter -eq $env:SystemDrive[0] }).Count) { return }
    $win = @()
    $esp = @()
    foreach ($part in $parts) {
        if (!$part.Guid -or $part.IsReadOnly) { continue }
        $fs = ($part | Get-Volume -ErrorAction SilentlyContinue).FileSystem
        if ($fs -eq 'NTFS' -and $part.GptType -eq '{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}') { $win += $part }
        if ($fs -eq 'FAT32' -and $part.GptType -eq '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}') { $esp += $part }
    }
    if ($win.Count -ne 1 -or $esp.Count -ne 1) { return }
    $used = @([IO.DriveInfo]::GetDrives() | ForEach-Object { $_.Name[0] })
    $used += @(Get-PSDrive -PSProvider FileSystem | ForEach-Object { $_.Name })
    $free = @('RYDEFGHIJKLMNOPQSTUVWXZ'.ToCharArray() | Where-Object { $used -notcontains $_ } | ForEach-Object { [string]$_ })
    $current = @($null,$null)
    if ([int]$win[0].DriveLetter) { $current[0] = [string]$win[0].DriveLetter }
    if ([int]$esp[0].DriveLetter) { $current[1] = [string]$esp[0].DriveLetter }
    [pscustomobject]@{ parts = @($win[0],$esp[0]); info = [ordered]@{
        disk = ([guid]$disk.Guid).ToString(); win = ([guid]$win[0].Guid).ToString()
        esp = ([guid]$esp[0].Guid).ToString(); letters = $current; free = $free
    }}
}
if ($null -ne $P.online_disk) {
    $offline = @(Get-OfflineGadgets)
    if ($offline.Count -ne 1) {
        throw 'Offline USB Gadget state changed. Refresh disks.'
    }
    $disk = $offline[0]
    if ([int]$disk.Number -ne [int]$P.online_disk -or $disk.IsBoot -ne $false -or $disk.IsSystem -ne $false -or
        $disk.BusType -ne 'USB' -or $disk.FriendlyName -notmatch '^(Linux\s+)?File-Stor Gadget(\s+USB Device)?$' -or
        $disk.IsOffline -ne $true) {
        throw 'Offline USB Gadget verification failed.'
    }
    Set-Disk -Number $disk.Number -IsOffline $false -ErrorAction Stop
    try { Update-HostStorageCache -ErrorAction SilentlyContinue } catch { }
    for ($i = 0; $i -lt 10; $i++) {
        if (@(Get-Gadgets | Where-Object { $_.Number -eq $disk.Number }).Count -eq 1) { break }
        Start-Sleep -Milliseconds 300
    }
    'true'
    return
}
if ($P.expected) {
    $expected = $P.expected
    for ($i = 0; $i -le 2; $i++) {
        $layout = Get-Layout
        $info = $layout.info
        if (!$info -or $info.disk -ne $expected.disk -or $info.win -ne $expected.win -or $info.esp -ne $expected.esp -or
            $info.letters[0] -ne $expected.letters[0] -or $info.letters[1] -ne $expected.letters[1]) {
            throw 'USB Gadget layout changed. Refresh drive letters.'
        }
        if ($i -eq 2) { break }
        $old = $info.letters[$i]
        $new = $P.desired[$i]
        if ($old -eq $new) { continue }
        $part = $layout.parts[$i]
        if (!$old -and $new -match '^[D-Z]$' -and $info.free -contains $new) {
            Add-PartitionAccessPath -InputObject $part -AccessPath ($new + ':\') -ErrorAction Stop
        } elseif (!$new -and $old -match '^[A-Z]$' -and ($old + ':') -ne $env:SystemDrive) {
            Remove-PartitionAccessPath -InputObject $part -AccessPath ($old + ':\') -ErrorAction Stop
        } else { throw 'Drive letter unavailable or unsafe.' }
        $expected.letters[$i] = $new
    }
    'true'
    return
}
$layout = Get-Layout
$gadgets = @(Get-Gadgets | ForEach-Object { $_.Number })
$offlineGadgets = @(Get-OfflineGadgets | ForEach-Object { [int]$_.Number })
$offlineDisk = if ($offlineGadgets.Count -eq 1) { $offlineGadgets[0] } else { $null }
$letters = @{}
$unlettered = 0
foreach ($part in @(Get-Partition -ErrorAction SilentlyContinue | Where-Object { $gadgets -contains $_.DiskNumber })) {
    if ([int]$part.DriveLetter) { $letters[[string]$part.DriveLetter] = $true }
    elseif ($part.GptType -eq '{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}') { $unlettered++ }
}
$system = $env:SystemDrive.Substring(0, 1)
$rows = @(foreach ($drive in [IO.DriveInfo]::GetDrives()) {
    $letter = $drive.Name.Substring(0, 1)
    if ($letter -eq $system -or -not $drive.IsReady) { continue }
    if ($drive.DriveType -ne 'Fixed' -and $drive.DriveType -ne 'Removable') { continue }
    [ordered]@{
        letter = $letter
        label = $drive.VolumeLabel
        file_system = $drive.DriveFormat
        size = $drive.TotalSize
        gadget = [bool]$letters[$letter]
        windows = [IO.File]::Exists("${letter}:\Windows\System32\config\SYSTEM")
        esp = ([IO.Directory]::Exists("${letter}:\EFI") -and $drive.DriveFormat -like 'FAT*')
    }
})
ConvertTo-Json -InputObject ([ordered]@{
    gadget = $layout.info
    gadget_disks = $gadgets.Count
    offline_gadget_disks = $offlineGadgets.Count
    offline_gadget_disk = $offlineDisk
    esp_without_letter = $unlettered
    volumes = $rows
}) -Depth 4 -Compress
