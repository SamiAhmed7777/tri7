# Staged Windows package application for disposable lifecycle acceptance.
# The startup recovery guard consumes an active journal; installer offers remain gated.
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

function Get-Tri7ActiveJournal([string]$Root) {
    return [IO.Path]::Combine($Root, 'bin', '.tri7-package-active.json')
}
function Open-Tri7PackageLock([string]$Root) {
    $path = [IO.Path]::Combine($Root, 'bin', '.tri7-package.lock')
    Assert-Tri7PlainPath $path
    return [IO.File]::Open($path, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
}
function Write-Tri7ActiveJournal([string]$Path, $Document, [string]$Nonce) {
    $temporary = $Path + '.' + $Nonce
    Assert-Tri7PlainPath $Path
    Assert-Tri7PlainPath $temporary
    $bytes = [Text.Encoding]::UTF8.GetBytes(($Document | ConvertTo-Json -Depth 6))
    $stream = [IO.File]::Open($temporary, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try { $stream.Write($bytes, 0, $bytes.Length); $stream.Flush($true) }
    finally { $stream.Dispose() }
    [IO.File]::Move($temporary, $Path)
}
# Caller holds the exact install-root exclusive lock and no owned GUI/node is
# running. Recompute every managed path instead of trusting absolute paths
# from the journal. Never copy/delete an unrecognized destination.

# A Windows DOS 8.3 alias and its long name can identify the same directory.
# Compare the handle's volume/file ID, not the spelling of its path. Refuse
# reparse points both before opening and on the final directory handle.
function Get-Tri7RootIdentity([string]$Path) {
    if (![IO.Path]::IsPathRooted($Path) -or ![IO.Directory]::Exists($Path)) { throw 'Recovery install root does not exist' }
    Assert-Tri7PlainPath $Path
    if (!('Tri7PackageRootIdentity' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class Tri7PackageRootIdentity {
    [StructLayout(LayoutKind.Sequential)]
    struct Info {
        public uint Attributes;
        public System.Runtime.InteropServices.ComTypes.FILETIME Created, Accessed, Written;
        public uint VolumeSerial, SizeHigh, SizeLow, Links, IndexHigh, IndexLow;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Identity {
        public ulong VolumeSerial, FileIdLow, FileIdHigh;
    }
    [DllImport("kernel32.dll", SetLastError=true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    static extern bool GetFileInformationByHandleEx(SafeFileHandle handle, int informationClass,
        out Identity info, uint size);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, ExactSpelling=true, SetLastError=true)]
    static extern SafeFileHandle CreateFileW(string path, uint access, uint share,
        IntPtr security, uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError=true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    static extern bool GetFileInformationByHandle(SafeFileHandle handle, out Info info);
    public static string Read(string path) {
        // OPEN_EXISTING, FILE_SHARE_READ|WRITE|DELETE,
        // FILE_FLAG_BACKUP_SEMANTICS|FILE_FLAG_OPEN_REPARSE_POINT.
        using (var h = CreateFileW(path, 0, 7, IntPtr.Zero, 3, 0x02200000, IntPtr.Zero)) {
            if (h.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            Info info;
            if (!GetFileInformationByHandle(h, out info))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            if ((info.Attributes & 0x10) == 0 || (info.Attributes & 0x400) != 0)
                throw new InvalidOperationException("Non-plain recovery root");
            Identity identity;
            // FileIdInfo: a 64-bit volume serial and a 128-bit file ID.
            if (!GetFileInformationByHandleEx(h, 18, out identity, (uint)Marshal.SizeOf(typeof(Identity))))
                throw new Win32Exception(Marshal.GetLastWin32Error());
            if (identity.FileIdHigh == 0 && identity.FileIdLow == 0)
                throw new InvalidOperationException("Unidentifiable recovery root");
            return String.Format("{0:x16}:{1:x16}:{2:x16}", identity.VolumeSerial, identity.FileIdHigh, identity.FileIdLow);
        }
    }
}
'@
    }
    return [Tri7PackageRootIdentity]::Read([IO.Path]::GetFullPath($Path))
}

function Restore-Tri7ActiveJournal([string]$Root) {
    $Root = [IO.Path]::GetFullPath($Root)
    $active = Get-Tri7ActiveJournal $Root
    Assert-Tri7PlainPath $active
    if (![IO.File]::Exists($active)) { return $false }
    $document = [IO.File]::ReadAllText($active) | ConvertFrom-Json
    if ($document.schema -ne 2 -or $document.root -isnot [string] -or $document.nonce -cnotmatch '^[a-f0-9]{32}$') {
        throw 'Invalid active package journal'
    }
    if ((Get-Tri7RootIdentity $document.root) -cne (Get-Tri7RootIdentity $Root)) {
        throw 'Recovery journal belongs to another installation root'
    }
    $nonce = [string]$document.nonce
    $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $records = @($document.files)
    if ($records.Count -eq 0 -or $records.Count -gt 4096) { throw 'Invalid recovery record count' }
    # Preflight all records before touching a single file.
    foreach ($record in $records) {
        $relative = [string]$record.relative
        if (!$seen.Add($relative)) { throw 'Duplicate recovery path' }
        $dest = Resolve-Tri7ManagedPath $Root $relative
        $backup = $dest + '.tri7-backup-' + $nonce
        Assert-Tri7PlainPath $backup
        if ($record.hadOld -isnot [bool] -or $record.newHash -notmatch '^[a-f0-9]{64}$' -or [long]$record.newLength -le 0) {
            throw 'Invalid recovery identity'
        }
        if ($record.hadOld) {
            if ($record.oldHash -notmatch '^[a-f0-9]{64}$' -or [long]$record.oldLength -le 0) { throw 'Invalid previous identity' }
            if ([IO.File]::Exists($dest) -and (Get-Tri7Sha256 $dest) -ieq $record.oldHash) {
                Assert-Tri7Bytes $dest $record.oldLength $record.oldHash
                continue
            }
            Assert-Tri7Bytes $backup $record.oldLength $record.oldHash
        }
        if ([IO.File]::Exists($dest)) { Assert-Tri7Bytes $dest $record.newLength $record.newHash }
    }
    foreach ($required in @('bin/tri7_wallet_gui.exe','bin/trust/tri7-update-root.json','tor/tor.exe','tor/TOR-LICENSE.txt','i2pd/i2pd.exe','i2pd/I2PD-LICENSE.txt')) {
        if (!$seen.Contains($required)) { throw 'Incomplete recovery file set' }
    }
    for ($i=$records.Count-1; $i -ge 0; $i--) {
        $record = $records[$i]
        $dest = Resolve-Tri7ManagedPath $Root ([string]$record.relative)
        $backup = $dest + '.tri7-backup-' + $nonce
        if ($record.hadOld) {
            if ([IO.File]::Exists($dest) -and (Get-Tri7Sha256 $dest) -ieq $record.oldHash) { continue }
            Assert-Tri7Bytes $backup $record.oldLength $record.oldHash
            $suffix = [Guid]::NewGuid().ToString('N')
            $restore = $dest + '.tri7-recovery-' + $suffix
            [IO.File]::Copy($backup, $restore, $false)
            Assert-Tri7Bytes $restore $record.oldLength $record.oldHash
            if ([IO.File]::Exists($dest)) {
                Assert-Tri7Bytes $dest $record.newLength $record.newHash
                [IO.File]::Replace($restore, $dest, ($dest + '.tri7-displaced-' + $suffix))
            } else { [IO.File]::Move($restore, $dest) }
            Assert-Tri7Bytes $dest $record.oldLength $record.oldHash
        } elseif ([IO.File]::Exists($dest)) {
            Assert-Tri7Bytes $dest $record.newLength $record.newHash
            [IO.File]::Delete($dest)
        }
    }
    # Verify the complete previous set, including absence of newly added files.
    foreach ($record in $records) {
        $dest = Resolve-Tri7ManagedPath $Root ([string]$record.relative)
        if ($record.hadOld) { Assert-Tri7Bytes $dest $record.oldLength $record.oldHash }
        elseif ([IO.File]::Exists($dest)) { throw 'New file remained after recovery' }
    }
    [IO.File]::Delete($active)
    return $true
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
    $packageLock = Open-Tri7PackageLock $root
    try {
    $active = Get-Tri7ActiveJournal $root
    if ([IO.File]::Exists($active)) { throw 'An interrupted package requires startup recovery' }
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
    # Keep recovery records and all verified prior file copies. Publish the
    # fixed, flushed active journal before the first live replacement.
    $journal = [IO.Path]::Combine($scratch, 'transaction.json')
    [IO.File]::WriteAllText($journal, (@{schema=2;root=$root;nonce=$nonce;version=$ExpectedVersion;files=$records} | ConvertTo-Json -Depth 6))
    Write-Tri7ActiveJournal $active @{schema=2;root=$root;nonce=$nonce;version=$ExpectedVersion;files=$records} $nonce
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
        [IO.File]::Delete($active)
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
        [IO.File]::Delete($active)
        throw "Package failed; verified rollback completed: $failure"
    }
    # The caller can verify/relaunch only after this success. No startup,
    # wallet/chain writes, registry changes, or automatic relaunch here.
    return $journal
    } finally { $packageLock.Dispose() }
}
