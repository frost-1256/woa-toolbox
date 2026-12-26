# Runs one embedded script on this PC or on the phone (WinRM) and prints its result between markers.
# Keep every script in this folder ASCII: Windows PowerShell 5.1 reads files without a BOM as ANSI.
param(
    [Parameter(Mandatory = $true)][string]$BodyFile,
    [Parameter(Mandatory = $true)][string]$ParamFile,
    [string]$ComputerName,
    [string]$CredentialXml
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

function Send-Result([bool]$Ok, [string]$Text) {
    $json = ConvertTo-Json -Compress -InputObject ([ordered]@{ ok = $Ok; text = $Text })
    $data = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($json))
    [Console]::Out.WriteLine('<<<WOA:' + $data + ':WOA>>>')
}

try {
    $utf8 = New-Object System.Text.UTF8Encoding $false
    $body = [scriptblock]::Create([IO.File]::ReadAllText($BodyFile, $utf8))
    $json = [IO.File]::ReadAllText($ParamFile, $utf8)
    if ($ComputerName) {
        $connect = @{ ComputerName = $ComputerName; ErrorAction = 'Stop' }
        if ($CredentialXml) { $connect.Credential = Import-Clixml -LiteralPath $CredentialXml }
        # The first connections after the phone wakes up often fail.
        $session = $null
        for ($try = 1; -not $session; $try++) {
            try { $session = New-PSSession @connect } catch {
                if ($try -ge 3) { throw }
                Start-Sleep -Seconds 2
            }
        }
        try { $out = Invoke-Command -Session $session -ScriptBlock $body -ArgumentList $json }
        finally { Remove-PSSession $session }
    } else {
        $out = & $body $json
    }
    Send-Result $true ([string](@($out) | Select-Object -Last 1))
} catch {
    Send-Result $false $_.Exception.Message
}
