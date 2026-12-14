#Requires -Version 7.2
<#
.SYNOPSIS
Seal a reviewed local release with the maintainer's Windows DSH identity.
.DESCRIPTION
Use only on a trusted signing machine with a reviewed checkout, PowerShell 7,
Python 3.11+, cryptography and PyNaCl. The expected digest must have been
reviewed independently. No network, key creation, overwrite or publishing.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Draft,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory)][ValidatePattern('^[a-fA-F0-9]{64}$')][string]$ApprovedDigest
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows signing machine required' }
$draftDir = (Resolve-Path -LiteralPath $Draft).Path
$dest = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $dest) { throw 'Output must be new' }
$doc = Join-Path $draftDir 'smd-update.json'
if ((Get-FileHash -LiteralPath $doc -Algorithm SHA256).Hash -ine $ApprovedDigest) {
    throw 'The manifest does not match the approved digest'
}
$pythonExe = (Get-Command python -CommandType Application | Select-Object -First 1).Source
$packager = Join-Path $PSScriptRoot 'release.py'
& $pythonExe -E -s -B $packager verify $draftDir --unsigned
if ($LASTEXITCODE -ne 0) { throw 'Draft verification failed' }

# The signing seed never enters the environment, arguments or release tools.
# Use a private pipe into an isolated interpreter. Pass only the detached
# signature and public verification key to the packager.
$code = @'
import hashlib, sys, subprocess, tempfile
from pathlib import Path
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
try:
    draft, dest, digest, packager = sys.argv[1:]
    raw = (Path(draft) / "smd-update.json").read_bytes()
    if len(raw) > 65536 or hashlib.sha256(raw).hexdigest() != digest.lower():
        raise ValueError()
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(sys.stdin.readline().strip()))
    pub = key.public_key()
    if pub.public_bytes_raw().hex() != sys.stdin.readline().strip():
        raise ValueError()
    sig = key.sign(raw)
    del key
    pub.verify(sig, raw)
    with tempfile.TemporaryDirectory(prefix="smd-proof-") as work:
        public = Path(work) / "public.hex"
        detached = Path(work) / "signature.hex"
        public.write_bytes(pub.public_bytes_raw().hex().encode())
        detached.write_bytes(sig.hex().encode() + b"\n")
        cmd = [sys.executable, "-E", "-s", "-B", packager]
        subprocess.run(cmd + ["seal", draft, dest, "--signature", detached, "--key-file", public],
                       stdin=subprocess.DEVNULL, check=True)
        subprocess.run(cmd + ["verify", dest, "--key-file", public], stdin=subprocess.DEVNULL, check=True)
except Exception:
    sys.exit(1)
'@
$secretName = 'smd-release-ed25519'
$folder = Join-Path $HOME '.dsh/secrets'
$file = Join-Path $folder ($secretName + '.json')
$sid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User
foreach ($item in @($folder, $file)) {
    if ((Get-Item -LiteralPath $item -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Unexpected redirection in signing key location'
    }
    $acl = Get-Acl -LiteralPath $item
    $rules = $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])
    if (-not $acl.AreAccessRulesProtected -or $rules.Count -ne 1 -or
        $rules[0].IdentityReference -ne $sid -or $rules[0].AccessControlType -ne 'Allow') {
        throw 'Private current-user ACL required'
    }
}
. (Join-Path $HOME '.dsh/scripts/dsh-secrets.ps1')
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $pythonExe
$start.RedirectStandardInput = $true
$start.StandardInputEncoding = [Text.Encoding]::ASCII
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
foreach ($item in @('-I', '-B', '-c', $code, $draftDir, $dest, $ApprovedDigest, $packager)) {
    $start.ArgumentList.Add($item)
}
$process = $null
$identity = $null
try {
    $identity = Get-DshSecret $secretName
    if ($identity.purpose -cne 'suck-my-disk/update-v2' -or
        $identity.algorithm -cne 'Ed25519' -or
        $identity.privateSeed -cnotmatch '^[a-f0-9]{64}$' -or
        $identity.publicKey -cnotmatch '^[a-f0-9]{64}$') {
        throw 'Incorrect signing identity'
    }
    $process = [Diagnostics.Process]::Start($start)
    $process.StandardInput.WriteLine($identity.privateSeed)
    $process.StandardInput.WriteLine($identity.publicKey)
    $identity = $null
    $process.StandardInput.Close()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw 'Release verification failed' }
} catch {
    throw 'Local signing or validation failed. Do not publish this output.'
} finally {
    $identity = $null
    if ($null -ne $process) { $process.Dispose() }
}
