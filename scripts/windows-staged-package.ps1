# Staged Windows package application for disposable lifecycle acceptance.
# Not wired into the desktop updater until interruption recovery is verified.
# The signed installer itself is never run against the live install root.
function Get-Tri7Sha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $sha.Dispose() }
    } finally { $stream.Dispose() }
}

function Assert-Tri7PlainPath([string]$Path) {
    $cursor = [IO.Path]::GetFullPath($Path)
    while (![string]::IsNullOrEmpty($cursor)) {
        if ([IO.File]::Exists($cursor) -or [IO.Directory]::Exists($cursor)) {
            if (([IO.File]::GetAttributes($cursor) -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Refusing reparse point: $cursor"
            }
        }
        $parent = [IO.Path]::GetDirectoryName($cursor)
        if ($parent -eq $cursor) { break }
        $cursor = $parent
    }
}

function Resolve-Tri7ManagedPath([string]$Root, [string]$Relative) {
    if ($Relative -cnotmatch '^(bin/tri7_wallet_gui\.exe|bin/trust/tri7-update-root\.json|tor/(tor\.exe|TOR-LICENSE\.txt)|i2pd/(i2pd\.exe|I2PD-LICENSE\.txt)|i2pd/certificates/(reseed|family)/[A-Za-z0-9_.-]+)$') {
        throw "Unexpected installer path: $Relative"
    }
    $leaf = [IO.Path]::GetFileName($Relative)
    if ($leaf -eq '.' -or $leaf -eq '..' -or $leaf.EndsWith('.')) { throw "Invalid filename: $Relative" }
    $path = [IO.Path]::GetFullPath([IO.Path]::Combine($Root, $Relative.Replace('/', '\')))
    if (!$path.StartsWith($Root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Managed path escaped root'
    }
    Assert-Tri7PlainPath $path
    return $path
}

function Assert-Tri7Bytes([string]$Path, [long]$Length, [string]$Digest) {
    if (![IO.File]::Exists($Path) -or $Length -le 0 -or
        $Digest -notmatch '^[0-9a-f]{64}$' -or
        ([IO.FileInfo]::new($Path)).Length -ne $Length -or
        (Get-Tri7Sha256 $Path) -ine $Digest) {
        throw "Payload length or digest mismatch: $Path"
    }
}

function Invoke-Tri7StagedPackage {
    param(
        [Parameter(Mandatory=$true)][string]$Installer,
        [Parameter(Mandatory=$true)][string]$ExpectedSha256,
        [Parameter(Mandatory=$true)][string]$ExpectedVersion,
        [Parameter(Mandatory=$true)][string]$RunningExe,
        [Parameter(Mandatory=$true)][string]$PrivateStageRoot
    )
    $ErrorActionPreference = 'Stop'
    $Installer = [IO.Path]::GetFullPath($Installer)
    $RunningExe = [IO.Path]::GetFullPath($RunningExe)
    $PrivateStageRoot = [IO.Path]::GetFullPath($PrivateStageRoot)
    Assert-Tri7PlainPath $Installer
    Assert-Tri7PlainPath $RunningExe
    Assert-Tri7PlainPath $PrivateStageRoot
    if ($ExpectedSha256 -notmatch '^[0-9a-f]{64}$' -or (Get-Tri7Sha256 $Installer) -ine $ExpectedSha256) {
        throw 'Signed installer hash mismatch'
    }
    $bin = [IO.Path]::GetDirectoryName($RunningExe)
    $root = [IO.Path]::GetDirectoryName($bin)
    if ([IO.Path]::GetFileName($bin) -ine 'bin' -or [IO.Path]::GetFileName($RunningExe) -ine 'tri7_wallet_gui.exe') {
        throw 'Running executable is not in the expected installed layout'
    }
    if (![IO.File]::Exists($RunningExe)) { throw 'Running installation missing' }
    if ($PrivateStageRoot.StartsWith($root.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase) -or $PrivateStageRoot -ieq $root) {
        # Explicit profile staging may be under the install root in existing
        # installations, but never let this fixture API touch wallet/node paths.
        throw 'Package staging must be separate from the installation root'
    }
    $versionInfo = [Diagnostics.FileVersionInfo]::GetVersionInfo($Installer)
    if ($versionInfo.Comments -cne 'TRI7 update-stage-v1' -or $versionInfo.ProductVersion -cne $ExpectedVersion -or
        $versionInfo.PrivateBuild -notmatch '^[0-9a-f]{64}$' -or $versionInfo.SpecialBuild -notmatch '^[0-9a-f]{64}$') {
        throw 'Authenticated staged installer contract/version missing'
    }

    $nonce = [Guid]::NewGuid().ToString('N')
    $scratch = [IO.Path]::Combine($PrivateStageRoot, 'package-' + $nonce)
    [void][IO.Directory]::CreateDirectory($scratch)
    [IO.File]::WriteAllText([IO.Path]::Combine($scratch, '.tri7-stage-token'), $nonce)
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Installer
    # NSIS /D must be the last argument, without quotes even if it has spaces.
    $start.Arguments = "/S /TRI7STAGE=$nonce /D=$scratch"
    $start.UseShellExecute = $false
    $setup = [Diagnostics.Process]::Start($start)
    try {
        if (!$setup.WaitForExit(120000)) { throw 'Payload extraction timed out; live install unchanged' }
        if ($setup.ExitCode -ne 0) { throw "Payload extraction failed: $($setup.ExitCode)" }
    } finally { $setup.Dispose() }

    $manifestPath = [IO.Path]::Combine($scratch, 'tri7-update-payload.json')
    Assert-Tri7PlainPath $manifestPath
    if ((Get-Tri7Sha256 $manifestPath) -ine $versionInfo.SpecialBuild) { throw 'Installer manifest hash mismatch' }
    $manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
    if ($manifest.schema -ne 1 -or $manifest.version -cne $ExpectedVersion) { throw 'Manifest identity mismatch' }
    $required = @('bin/tri7_wallet_gui.exe','bin/trust/tri7-update-root.json','tor/tor.exe','tor/TOR-LICENSE.txt','i2pd/i2pd.exe','i2pd/I2PD-LICENSE.txt')
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $records = @()
    foreach ($file in $manifest.files) {
        $relative = [string]$file.path
        if (!$seen.Add($relative)) { throw "Duplicate package path: $relative" }
        $source = Resolve-Tri7ManagedPath $scratch $relative
        $dest = Resolve-Tri7ManagedPath $root $relative
        Assert-Tri7Bytes $source $file.length $file.sha256
        if ($relative -ceq 'bin/tri7_wallet_gui.exe' -and $file.sha256 -ine $versionInfo.PrivateBuild) {
            throw 'Staged GUI does not match installer-authenticated executable identity'
        }
        $records += [pscustomobject]@{relative=$relative; source=$source; dest=$dest;
            newHash=[string]$file.sha256; newLength=[long]$file.length;
            staged=($dest+'.tri7-new-'+$nonce); backup=($dest+'.tri7-backup-'+$nonce);
            hadOld=[IO.File]::Exists($dest); oldHash=''; oldLength=0}
    }
    foreach ($path in $required) { if (!$seen.Contains($path)) { throw "Missing managed payload: $path" } }
    # Refuse unexpected extracted files even if NSIS wrote them inside scratch.
    foreach ($file in [IO.Directory]::EnumerateFiles($scratch, '*', [IO.SearchOption]::AllDirectories)) {
        $relative = $file.Substring($scratch.Length + 1).Replace('\','/')
        if ($relative -notin @('.tri7-stage-token','tri7-update-payload.json') -and !$seen.Contains($relative)) {
            throw "Unexpected extracted file: $relative"
        }
    }

    # Keep the GUI binary last. Prepare and authenticate all destination-side
    # siblings before any replacement. A failed preparation touches no live
    # executable. Existing user data and unrelated files are not in this list.
    $records = @($records | Sort-Object @{Expression={if ($_.relative -ceq 'bin/tri7_wallet_gui.exe') {1} else {0}}},relative)
    foreach ($record in $records) {
        if ([IO.Directory]::Exists($record.dest) -or [IO.File]::Exists($record.staged) -or [IO.File]::Exists($record.backup)) {
            throw "Unexpected live/staging path: $($record.relative)"
        }
        if ($record.hadOld) {
            $record.oldHash = Get-Tri7Sha256 $record.dest
            $record.oldLength = ([IO.FileInfo]::new($record.dest)).Length
        }
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($record.dest))
        Assert-Tri7PlainPath $record.dest
        [IO.File]::Copy($record.source, $record.staged, $false)
        Assert-Tri7Bytes $record.staged $record.newLength $record.newHash
    }
    # Keep recovery records and all verified prior file copies until a later
    # independently validated interruption-recovery flow can consume them.
    $journal = [IO.Path]::Combine($scratch, 'transaction.json')
    [IO.File]::WriteAllText($journal, (@{schema=1;root=$root;version=$ExpectedVersion;files=$records} | ConvertTo-Json -Depth 6))
    $attempted = @()
    try {
        foreach ($record in $records) {
            Assert-Tri7PlainPath $record.dest
            Assert-Tri7Bytes $record.staged $record.newLength $record.newHash
            if ($record.hadOld) {
                Assert-Tri7Bytes $record.dest $record.oldLength $record.oldHash
            } elseif ([IO.File]::Exists($record.dest)) { throw 'Destination appeared during update' }
            $attempted += $record
            if ($record.hadOld) {
                [IO.File]::Replace($record.staged, $record.dest, $record.backup)
                Assert-Tri7Bytes $record.backup $record.oldLength $record.oldHash
            } else {
                [IO.File]::Move($record.staged, $record.dest)
            }
            Assert-Tri7Bytes $record.dest $record.newLength $record.newHash
        }
        foreach ($record in $records) { Assert-Tri7Bytes $record.dest $record.newLength $record.newHash }
        if ((Get-Tri7Sha256 $RunningExe) -ine $versionInfo.PrivateBuild) { throw 'Installed GUI identity mismatch' }
        [IO.File]::WriteAllText([IO.Path]::Combine($scratch,'committed.marker'), 'verified')
    } catch {
        $failure = $_.Exception.Message
        $rollbackErrors = @()
        for ($i=$attempted.Count-1; $i -ge 0; $i--) {
            $record = $attempted[$i]
            try {
                Assert-Tri7PlainPath $record.dest
                if ($record.hadOld) {
                    if ([IO.File]::Exists($record.dest) -and
                        (Get-Tri7Sha256 $record.dest) -ieq $record.oldHash) { continue }
                    Assert-Tri7Bytes $record.backup $record.oldLength $record.oldHash
                    $restore = $record.dest + '.tri7-restore-' + $nonce
                    [IO.File]::Copy($record.backup, $restore, $false)
                    Assert-Tri7Bytes $restore $record.oldLength $record.oldHash
                    if ([IO.File]::Exists($record.dest)) {
                        # Refuse to overwrite bytes not belonging to this transaction.
                        Assert-Tri7Bytes $record.dest $record.newLength $record.newHash
                        [IO.File]::Replace($restore, $record.dest, ($record.dest + '.tri7-displaced-' + $nonce))
                    } else { [IO.File]::Move($restore, $record.dest) }
                    Assert-Tri7Bytes $record.dest $record.oldLength $record.oldHash
                } elseif ([IO.File]::Exists($record.dest)) {
                    # Only remove the exact new file introduced by this transaction.
                    Assert-Tri7Bytes $record.dest $record.newLength $record.newHash
                    [IO.File]::Delete($record.dest)
                }
            } catch { $rollbackErrors += "$($record.relative): $($_.Exception.Message)" }
        }
        if ($rollbackErrors.Count -gt 0) {
            throw "Package failed; rollback incomplete, retain journal $journal; $failure; $($rollbackErrors -join '; ')"
        }
        [IO.File]::WriteAllText([IO.Path]::Combine($scratch,'rolled-back.marker'), 'verified')
        throw "Package failed; verified rollback completed: $failure"
    }
    # The caller can verify/relaunch only after this success. No startup,
    # wallet/chain writes, registry changes, or automatic relaunch here.
    return $journal
}
