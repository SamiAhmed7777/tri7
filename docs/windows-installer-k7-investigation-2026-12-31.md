# TRI7 Windows installer K7 investigation — 2026-12-31

**Status: unresolved detection; release blocked pending K7 analysis and ordinary WinGet validation.** Static provenance verified in part; not a malware clearance. No suspect executable was run, no antivirus exclusions/waivers used, no release/tag/installer modification or marketplace submission made.

## Evidence
- [7.0.6 scan](https://github.com/microsoft/winget-pkgs/pull/522861#issuecomment-8253478203): 2026-12-31 12:05:14 UTC, K7 Riskware (005cefc81), row has the exact **whole installer** SHA-256. PR open, Binary-Validation-Error.
- [7.0.4 original scan](https://github.com/microsoft/winget-pkgs/pull/512927#issuecomment-7907730684): same detection, whole original installer. [Revised PR](https://github.com/microsoft/winget-pkgs/pull/512927/files) now points to setup-winget.exe and is labeled Azure-Pipeline-Passed / Validation-Completed, open/unmerged. Not evidence that the complete original installer passed.
- [7.0.3 baseline](https://github.com/microsoft/winget-pkgs/pull/498811) open/unmerged, labels Azure-Pipeline-Passed / Validation-Completed.
- [7.0.6 Windows build job](https://github.com/SamiAhmed7777/tri7/actions/runs/52910471172/job/163806440224), tag commit bb81364ac7721172d6f4dd18333d44e3fc9d6a59: job success, logged Tor and I2P archive digest checks, component SHA-256s, NSIS 3.13.0, and installer/portable hashes. These logs match the downloaded bytes.
- [PurpleI2P release](https://github.com/PurpleI2P/i2pd/releases/tag/3.0.0): downloaded official ZIP matches GitHub's asset digest and the project pin. Signed SHA512SUMS exists, but signature verification with independently trusted upstream key is not completed.
- Tor official dist and archive URLs both returned HTTP 403 here. CI logs and project pin corroborate the installed Tor binary; independent signed upstream archive retrieval/verification is still outstanding.

## Actual original bytes
Downloaded directly from published GitHub assets. SHA-256 independently computed, all matched release metadata (and, for initial three installers, corresponding WinGet scan/submission hashes).

|Version/package|Setup SHA-256|Portable ZIP SHA-256|
|---|---|---|
|7.0.3|707c8699a4af9d91b42eb0f43b2ef1762d17dfde7f7168171667fb9be26dd563|49b60ceef911ad68c7c322e4c70a5e1da8f1280012506bcb926f9107f8524ed0|
|7.0.4 original|154f3b6925739dcf95dabf9ca27540b1b25f86f9c6dc3db7b9e403f97f166c88|3a0ced3c448566a12f355f5b679673391ac1f171f63a3c73d22b49c33bbbf8a2|
|7.0.4 revised WinGet|d1b4feeacb4427c93ccd35428c61b34f729352ab834cb4cc7dcd7344a79c4326|n/a|
|7.0.6|00a758746195ff99bc9ccf9cc4b12ba4412472cf375b1b8114e6353a052543b7|a76d1685e5793b405c11dd891b239aa108728192502191ed045fe0ac872212fb|

## Extracted executable inventory
Extracted without executing, using 7-Zip 26.07 Linux x64 (official release archive SHA-256 727abe35ce156da6eb45c369467e2d10ca22939b647fe5c011745d9556a55615). Installer and matching portable ZIP have identical GUI/Tor/i2pd bytes.

|Path|7.0.3|7.0.4 original|7.0.4 revised WinGet|7.0.6|
|---|---|---|---|---|
|bin/tri7_wallet_gui.exe|19cdc81e9964fdb8dde1775901684168d32d6ccbe4002490c4925fbae995d161|09c2280d920ceeef1bc1f502e570a4020a50395332fce68aa3fe97a715876b0b|same as original|9756fed77102d435ff4a45bf34c3e9518dc8994c648d7d03060d9443ecdac026|
|tor/tor.exe|da22856f95ee24f8ace4ad1ab04acbd818fd6c3042bc3cf8f1d7cc3fa3edcb2b|67a4e82af0ff88e04d0cda06d185ce9f140001f182d485295f6e0442925abf43|same as original|same as 7.0.4|
|i2pd/i2pd.exe|absent|6f501e1f4625ad5f3f1075e2fd4f4096aaf664386b04c526cee9b05a7301c2a2|absent|same as 7.0.4|
|$PLUGINSDIR/System.dll|afe032f942e2ed0bf7494ec08ba813f5739fb522c640bde81d30ecaf9f894432|same|b89448b9fd7be5ef215cac6d973a57c0e75e1fffa25552afe174855c9b71fdf9|same as 7.0.3|
|$PLUGINSDIR/nsDialogs.dll|9c76f4d53ceee2a471c936e0899688405e1009ce962d140e9acb49ed68d114cb|same|778b2bfbf3f4e641161f40c8174442a4d3865f097e3a2a383356dbfcac8005ab|same as 7.0.3|
|uninstall.exe|13d832d332aed9905f21ed41eec4b1206537e4ac005e44fd17b7fe92bb1d1009|7b6dd92a70fa11750d22ee91315a2ad960411c990095fc12b12c28cef16f9a9e|460644e7ee580364bbfe15ea8be33e5285a8991bf7a519db1e00559b53a79180|2198633ac2054f2ec2e643941bc01df3eb0b62cca5a48433a1d06b6bf8219f7d|

The PE security directory was zero (no embedded Authenticode certificate table) for the four setups and every inspected executable/DLL in the three standard setups. This is not proof of maliciousness. NSIS plugin upstream identity has not been independently authenticated. Signed, traceable builds may improve provenance, but signing is not a detection fix and no certificate purchase is authorized.

The upstream i2pd 3.0.0 ZIP (973abdd5793e05cd21171ee701f3e2603d756543872dfb81d0a5c2d1a3ff3fb3) contains exactly the same i2pd.exe. All 25 installed family/reseed CRT files in each of 7.0.4 original and 7.0.6 matched corresponding upstream ZIP members byte-for-byte. Tor archive pin changed from 16.0.1 (9eed3c3ff1fe43df034ce360196c9ec95472560d77ff55614d0cd5120edea27b) to 16.0.4 (a604c095282582fb7a466a47c945715f0ea148cbe8bbfe71a070970c702dbbd9). 7.0.4/7.0.6 also ship the TUF root, unlike 7.0.3.

## Interpretation
The passed revised 7.0.4 setup shares wallet and Tor bytes with its blocked original but omits i2pd and has different NSIS DLLs/uninstaller. i2pd is the leading candidate, **not a confirmed culprit**: the wrapper, plugins and payload combination are confounders; K7 may flag a complete installer heuristically. Do not substitute the stripped installer or alter packaging merely to make the scanner pass. Provenance is not a scanner verdict.

## Reproduce static audit
From a disposable Linux directory, install a trusted 7-Zip or verify the official 26.07 archive against the hash above. Use the original assets, not a rebuilt installer. Never run any extracted EXE.

```bash
set -euo pipefail
mkdir -p inputs extracted
for v in 7.0.3 7.0.4 7.0.6; do
  for suffix in win64-setup.exe win64-gui-portable-tor.zip; do
    f=CryptographicTriangles-$v-$suffix
    curl -fL -o "inputs/$f" "https://github.com/SamiAhmed7777/tri7/releases/download/v$v/$f"
  done
done
f=CryptographicTriangles-7.0.4-win64-setup-winget.exe
curl -fL -o "inputs/$f" "https://github.com/SamiAhmed7777/tri7/releases/download/v7.0.4/$f"
curl -fL -o inputs/i2pd.zip https://github.com/PurpleI2P/i2pd/releases/download/3.0.0/i2pd_3.0.0_win64_mingw.zip
sha256sum inputs/*
# STOP on any mismatch with the table / upstream ZIP pin.
for v in 7.0.3 7.0.4 7.0.6; do
  7zz x -y "-oextracted/$v" "inputs/CryptographicTriangles-$v-win64-setup.exe"
done
7zz x -y -oextracted/7.0.4-winget "inputs/$f"
find extracted -type f -print0 | sort -z | xargs -0 sha256sum
python3 - <<'PY'
import zipfile, pathlib
with zipfile.ZipFile('inputs/i2pd.zip') as upstream:
    for v in ['7.0.4', '7.0.6']:
        base = pathlib.Path('extracted') / v / 'i2pd'
        assert (base/'i2pd.exe').read_bytes() == upstream.read('i2pd.exe')
        certs = list((base/'certificates').rglob('*.crt'))
        assert len(certs) == 25
        for p in certs:
            assert p.read_bytes() == upstream.read('contrib/'+p.relative_to(base).as_posix())
    print('i2pd executable and certificates match upstream')
for v in ['7.0.3','7.0.4','7.0.6']:
    with zipfile.ZipFile(f'inputs/CryptographicTriangles-{v}-win64-gui-portable-tor.zip') as z:
        for n in ['tri7_wallet_gui.exe','tor/tor.exe']+(['i2pd/i2pd.exe'] if v!='7.0.3' else []):
            p = pathlib.Path('extracted')/v/('bin/'+n if '/' not in n else n)
            assert p.read_bytes()==z.read(n)
print('portable/installer executable parity passed')
PY
```

## Corrective work on this branch
- CI additionally pins the extracted Tor and i2pd executable hashes, and rejects mismatched staging bytes before installer compilation. Archive pins remain enforced. No daemon or consensus change. YAML parsed locally; both SHA-256 pins match actual 7.0.6 extracted executables and modified-byte negative controls differ. PowerShell Windows workflow itself not run in this session.
- Replaced an unsafe old AVG workaround note with stop-and-investigate guidance.
- Packaging currently labels project README files as TOR-LICENSE.txt/I2PD-LICENSE.txt. A separate compliance follow-up should supply actual upstream license/third-party notices after reviewing upstream distributions; no speculative binary modification.
- No tag, release, main-branch merge, deployment, paid scanner or workflow dispatch. Branch only, to avoid triggering hosted PR workflows pending approval for a verified no-charge test lane.

## Remaining acceptance gates
1. Independently verify signed Tor release checksums / signature and i2pd SHA512SUMS signature using established upstream keys. Track NSIS and its plugins against a trusted distribution; record exact inputs and hashes.
2. Request K7 analysis of the unchanged blocked 7.0.6 original installer and its independently extracted components (including i2pd, Tor, GUI, NSIS plugins and uninstaller), with SHA-256 and detection ID. K7's official [false detection procedure](https://support.k7computing.com/index.php?%2Fselfhelp%2Fview-article%2FProcedure-for-Submitting-False-Detection-Files-to-K7-Support=) is the appropriate route. No assumption of false positive, no execution of quarantined files. K7 engine/signatures not available here, no vendor result received.
3. If K7 finds a genuine security issue, fix or replace the affected dependency using verified upstream sources and review the security impact. If vendor confirms misclassification, obtain written correction/reclassification and re-scan **the same complete installer hash**. Do not remove either transport, manipulate signatures, ask for bypass, or resubmit a reduced installer to evade scanning.
4. On an isolated Windows test VM, ordinary security scanning must pass for the complete candidate. Confirm install/uninstall/update trust-root handling, wallet launch, bundled Tor SOCKS/bootstrap and onion peer connectivity, I2P SAM/SOCKS, outbound and inbound I2P peer connectivity, restart/stable destinations, and system daemon coexistence. Preserve existing data. Only then, following separate release authorization, publish and validate the exact full installer via the normal WinGet pipeline. Current PR remains blocked until normal scan succeeds.
