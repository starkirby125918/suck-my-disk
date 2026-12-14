# Guest-only half of windows_safety.py. Do not run in a regular desktop session.
# Windows uses system Restore. Never use a global Undo, empty the bin, inspect
# its private files, or infer an action from a localized column position.
param(
    [Parameter(Mandatory = $true)]
    [ValidatePattern('^[a-fA-F0-9]{64}$')]
    [string]$ExpectedHash
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Check identity before any Shell access, state creation or executable launch.
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if (($identity.Name.Split('\')[-1] -ine 'WDAGUtilityAccount') -or
    ($env:USERPROFILE -ine 'C:\Users\WDAGUtilityAccount') -or
    ($PSScriptRoot -ine 'C:\SmdVerificationSource') -or
    ($env:SystemDrive -ine 'C:')) {
    throw 'Only the isolated Windows Sandbox guest is supported'
}
$source = Join-Path $PSScriptRoot 'smd.exe'
if ((Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ine $ExpectedHash) {
    throw 'Unexpected binary in the read-only guest share'
}

function Wait-SmdObservation {
    param([scriptblock]$Check, [string]$Failure)
    for ($attempt = 0; $attempt -lt 100; ++$attempt) {
        if (& $Check) { return }
        Start-Sleep -Milliseconds 150
    }
    throw $Failure
}

function Invoke-SmdFixture {
    param([string[]]$Arguments)
    $result = & $cli @Arguments --root $root --json
    if ($LASTEXITCODE -ne 0) { throw "CLI returned $LASTEXITCODE. Do not retry." }
    return ($result | ConvertFrom-Json)
}

# Keep guest data off the mapped share. A new Sandbox loses this entire
# private tree when closed, including any artifacts of a failed check.
$id = [Guid]::NewGuid().ToString('N')
$work = Join-Path $env:USERPROFILE "smd-test-$id"
$root = Join-Path $work 'tree'
$cli = Join-Path $work 'smd.exe'
$leaf = "fixture-$id.AppImage"
$target = Join-Path $root $leaf
$sentinel = Join-Path $root 'untouched.bin'
# The guest may be elevated. Elevated builds refuse SMD_HOME overrides.
# A fresh guest has its own disposable profile and no application state.
if (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'smd-port')) {
    throw 'Use a fresh Windows Sandbox with an empty SuckMyDisk profile'
}
$env:SMD_HOME = $null
$env:SMD_LANG = 'en'
New-Item -ItemType Directory -Path $work | Out-Null
New-Item -ItemType Directory -Path $root | Out-Null
Copy-Item -LiteralPath $source -Destination $cli
if ((Get-FileHash -LiteralPath $cli -Algorithm SHA256).Hash -ine $ExpectedHash) {
    throw 'Guest copy did not match the expected CLI'
}
[IO.File]::WriteAllText($target, "Synthetic payload $id")
[IO.File]::WriteAllText($sentinel, "Unrelated marker $id")
$before = (Get-FileHash -LiteralPath $target).Hash
$unchanged = (Get-FileHash -LiteralPath $sentinel).Hash
$plan = Invoke-SmdFixture -Arguments @('uninstall', $leaf)
if (($plan.planId -notmatch '^[a-f0-9]{64}$') -or ($plan.items.Count -ne 1) -or
    ($plan.items[0].path -cne $target) -or
    ($plan.items[0].action.PSObject.Properties.Name -join ',' -cne 'trash') -or
    ($plan.items[0].action.trash.path -cne $target)) {
    throw 'Refusing a preview that does not name exactly the synthetic file'
}
$shell = New-Object -ComObject Shell.Application
$bin = $shell.NameSpace(10)
if (($null -eq $bin) -or ($bin.Items().Count -ne 0)) {
    throw 'A fresh sandbox with an empty Recycle Bin is required'
}
$results = @(Invoke-SmdFixture -Arguments @('reclaim', '--yes', '--plan', $plan.planId))
if (($results.Count -ne 1) -or ($results[0].status -ne 'done') -or
    ($results[0].path -cne $target) -or (Test-Path -LiteralPath $target)) {
    throw 'Recycle was not confirmed. Do not retry.'
}
$journal = @(Invoke-SmdFixture -Arguments @('journal'))
if (($journal.Count -ne 1) -or ($journal[0].action -ne 'trash') -or
    ($journal[0].path -cne $target) -or ($journal[0].status -ne 'done') -or
    ($journal[0].PSObject.Properties.Name -contains 'recoveries')) {
    throw 'Expected one completed Windows recycle without a Linux recovery ID'
}
Wait-SmdObservation { $bin.Items().Count -eq 1 } 'Expected exactly one recycled fixture'
$items = $bin.Items()
if ($items.Count -ne 1) { throw 'Recycle Bin contents changed' }
$item = $items.Item(0)
if (($item.Name -cne $leaf) -or ($item.ExtendedProperty('System.Recycle.DeletedFrom') -ine $root)) {
    throw 'Recycle Bin item does not match the synthetic name and original directory'
}
# Use an advertised Restore verb only (English or Chinese). Never invoke a
# default verb, which could launch an application.
$restore = @($item.Verbs() | Where-Object {
    ($_.Name -replace '&', '').Trim() -match '^(Restore|\u8fd8\u539f|\u9084\u539f)(\([a-z]\))?$'
})
if (($restore.Count -ne 1) -or (Test-Path -LiteralPath $target) -or ($bin.Items().Count -ne 1)) {
    throw 'Restore is not unique or the destination is occupied'
}
$restore[0].DoIt()
Wait-SmdObservation {
    (Test-Path -LiteralPath $target -PathType Leaf) -and ($bin.Items().Count -eq 0)
} 'The system did not restore the file to its original path'
if (((Get-FileHash -LiteralPath $target).Hash -ne $before) -or
    ((Get-FileHash -LiteralPath $sentinel).Hash -ne $unchanged)) {
    throw 'Restored payload or unrelated marker changed'
}
Write-Output 'PASS guest recycle, journal, system Restore, payload and unrelated marker hashes'
