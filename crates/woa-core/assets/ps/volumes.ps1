# Lists the drives of this PC that may be the Windows and ESP volumes of the phone. Changes nothing.
$gadgets = @(Get-Disk -ErrorAction SilentlyContinue | Where-Object { $_.FriendlyName -like '*File-Stor Gadget*' } | ForEach-Object { $_.Number })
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
ConvertTo-Json -InputObject ([ordered]@{ gadget_disks = $gadgets.Count; esp_without_letter = $unlettered; volumes = $rows }) -Depth 4 -Compress
