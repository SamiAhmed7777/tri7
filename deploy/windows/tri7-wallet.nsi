; tri7 Wallet — Cryptographic Triangles (TRI) NSIS installer
; ONE file installs ONE program: tri7_wallet_gui.exe IS the wallet AND the
; node (welded in-process, src/node_embedded.rs). No follow_tip.exe, no
; tri7.exe, no txhistory.exe in the user's folder.
; VERSION: overridable from CI (makensis -DVERSION=<ver>) so the installer
; metadata AND the output filename carry the Cargo.toml version — the in-app
; auto-updater (src/updater.rs) resolves release assets as
; CryptographicTriangles-<ver>-win64-setup.exe.

!define APPNAME "Cryptographic Triangles"
; Shown to the user (shortcuts, Start Menu, Add/Remove Programs, installer title).
; APPNAME stays the folder/registry identity so upgrades keep the same install.
!define DISPLAYNAME "Cryptographic Triangles Tri7"
!define COMPANY "Triangles"
!ifndef VERSION
!define VERSION "7.0.2"
!endif
!define EXEDIR "."

Name "${DISPLAYNAME} ${VERSION}"
OutFile "CryptographicTriangles-${VERSION}-win64-setup.exe"
InstallDir "$LOCALAPPDATA\Tri7Wallet"
InstallDirRegKey HKCU "Software\Tri7Wallet" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!define MUI_ICON "assets\triangles.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var TRI7Stage
!ifdef GUI_SHA256
  !ifndef MANIFEST_SHA256
    !error "GUI_SHA256 requires MANIFEST_SHA256"
  !endif
  VIProductVersion "${VERSION}.0"
  ; FileVersionInfo requires FileVersion to select a populated language table.
  VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}.0"
  VIAddVersionKey /LANG=1033 "FileDescription" "${DISPLAYNAME} Installer"
  VIAddVersionKey /LANG=1033 "ProductName" "${DISPLAYNAME}"
  VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
  VIAddVersionKey /LANG=1033 "PrivateBuild" "${GUI_SHA256}"
  VIAddVersionKey /LANG=1033 "SpecialBuild" "${MANIFEST_SHA256}"
  VIAddVersionKey /LANG=1033 "Comments" "TRI7 update-stage-v1"
!endif

; ---------------------------------------------------------------------
; The wallet lives in ONE folder: wallet.dat, the node's chain store and
; the programs sit together, so the operator can copy that folder to move
; the wallet. The install folder therefore IS the wallet folder:
;   <wallet folder>\wallet.dat        the wallet (never touched by us)
;   <wallet folder>\bin\*.exe         the GUI wallet, the node, the CLI
;   <wallet folder>\node\state\...     the chain store the GUI's node uses
;   <wallet folder>\node\triangles.conf the node's config
; The GUI is launched with --wallet <folder>\wallet.dat so it always opens
; THIS wallet, and the node shortcut uses the same folder - the two can
; never end up fighting over different state directories.
; ---------------------------------------------------------------------

Function .onInit
  ; A managed updater may extract the authenticated payload into an
  ; isolated directory. NSIS consumes /D=<path> before .onInit, so require
  ; a fresh nonce file in that directory. Never fall back to the registry
  ; or normal installer paths for a stage request.
  StrCpy $TRI7Stage "0"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/TRI7STAGE=" $R1
  IfErrors stage_option_absent
  !ifdef GUI_SHA256
    IfSilent 0 stage_refused
    StrLen $R2 $R1
    StrCmp $R2 "32" 0 stage_refused
    IfFileExists "$INSTDIR\.tri7-stage-token" 0 stage_refused
    ClearErrors
    FileOpen $R3 "$INSTDIR\.tri7-stage-token" r
    IfErrors stage_refused
    FileRead $R3 $R4
    FileClose $R3
    StrCmp $R4 $R1 0 stage_refused
    StrCpy $TRI7Stage "1"
    Return
  !endif
  Goto stage_refused
stage_option_absent:
  ClearErrors
  ${GetOptions} $R0 "/TRI7STAGE" $R1
  IfErrors ordinary_init
stage_refused:
  SetErrorLevel 3
  Abort
ordinary_init:
  ; Pick the install folder (= the wallet folder). NOTE: no Abort here - in
  ; an .onInit callback Abort terminates the whole installer instead of
  ; ending the search, so the folder is selected with plain jumps.

  ; 1. a remembered install wins
  ReadRegStr $0 HKCU "Software\Tri7Wallet" "InstallDir"
  IfFileExists "$0\bin\tri7_wallet_gui.exe" 0 remembered_done
    StrCpy $INSTDIR "$0"
    Goto done
remembered_done:

  ; 2. the folder this installer was RUN FROM: drop the installer into the
  ;    wallet's folder and it installs itself right beside the wallet
  GetFullPathName $0 $EXEDIR
  IfFileExists "$0\wallet.dat" 0 exedir_done
    StrCpy $INSTDIR "$0"
    Goto done
exedir_done:

  ; 3. the default per-user folder (the MUI directory page below still lets
  ;    the operator browse to any existing wallet folder)
  StrCpy $INSTDIR "$LOCALAPPDATA\Tri7Wallet"
done:
FunctionEnd

Section "Install"
  ClearErrors
  SetOutPath "$INSTDIR\bin"
  ; ONE program: the wallet with the node welded in. Legacy installs that
  ; carried follow_tip.exe / tri7.exe / txhistory.exe keep those files on
  ; disk (the GUI ignores them — harmless); the uninstaller removes them.
  File "${EXEDIR}\tri7_wallet_gui.exe"
  IfErrors install_failed

  ; The TUF trust root ships INSIDE the install, next to the exe, at
  ; exactly the path the updater looks for (default_trust_root_path() ->
  ; <exe dir>/trust/tri7-update-root.json). Without it the client has no
  ; authenticated source and the updater stays INACTIVE.
  SetOutPath "$INSTDIR\bin\trust"
  File /oname=tri7-update-root.json "${EXEDIR}\tri7-update-root.json"
  IfErrors install_failed

  ; Tor — the wallet SHIPS the REAL tor daemon (Sami 2026-11-11: "I want
  ; tor Fully integrated into the wallet so that it should work on the
  ; laptop as well"). CI fetches the PINNED Tor Expert Bundle with a
  ; SHA256 gate (.github/workflows/ci.yml) into tor-bundle\; it is
  ; installed under the app dir and the node supervisor
  ; (src/gui/node_supervisor.rs) runs tor\tor.exe as a hidden child with a
  ; generated client-only torrc — zero user steps. A machine whose own
  ; system tor already answers on 9050 uses that instead (never two). No
  ; tor-bundle\ payload (local manual builds) → comment these two File
  ; lines out; the wallet then runs WITHOUT tor (honest status bar).
  SetOutPath "$INSTDIR\tor"
  File "tor-bundle\tor.exe"
  File /oname=TOR-LICENSE.txt "tor-bundle\README.md"
  IfErrors install_failed

  ; I2P — the wallet SHIPS the REAL i2pd daemon too (Sami, standing: "I2P
  ; IS FIRST-CLASS … the fleet is dual-network"). CI fetches the PINNED
  ; official win64-mingw build with a SHA256 gate (.github/workflows/ci.yml)
  ; into i2pd-bundle\; it is installed under the app dir (binary + the
  ; official reseed certificates) and the node supervisor
  ; (src/gui/node_supervisor.rs, I2pSupervisor) runs i2pd\i2pd.exe as a
  ; hidden child with GENERATED configs — the user never touches a config
  ; file. A machine whose own system i2pd already answers on 4447 uses that
  ; instead (never two). No i2pd-bundle\ payload (local manual builds) ->
  ; comment these lines out; the wallet then runs WITHOUT i2p (honest
  ; status bar, tor still ships).
  SetOutPath "$INSTDIR\i2pd"
  File "i2pd-bundle\i2pd.exe"
  File /oname=I2PD-LICENSE.txt "i2pd-bundle\I2PD-LICENSE.txt"
  IfErrors install_failed
  SetOutPath "$INSTDIR\i2pd\certificates\reseed"
  File "i2pd-bundle\certificates\reseed\*.crt"
  IfErrors install_failed
  SetOutPath "$INSTDIR\i2pd\certificates\family"
  File "i2pd-bundle\certificates\family\*"
  IfErrors install_failed


  ; Payload-only extraction stops here. No installed wallet/node directory,
  ; registry entry, desktop or Start Menu shortcut, or uninstaller is changed.
  StrCmp $TRI7Stage "1" 0 ordinary_install
  !ifdef GUI_SHA256
    SetOutPath "$INSTDIR"
    File /oname=tri7-update-payload.json "${EXEDIR}\tri7-update-payload.json"
    IfErrors install_failed
    SetErrorLevel 0
    Goto install_done
  !endif
  Goto install_failed
ordinary_install:
  ; the chain store + config live beside the wallet: the GUI's node
  ; supervisor uses <wallet folder>\node\state and
  ; <wallet folder>\node\triangles.conf (verified in src/gui/app.rs +
  ; src/gui/node_supervisor.rs)
  CreateDirectory "$INSTDIR\node\state"

  ; no starter config shipped: tri7d/GUI generate their own defaults on first
  ; run and the operator decides staking/transport settings in-app

  ; registry for reinstall path memory + uninstall entry
  WriteRegStr HKCU "Software\Tri7Wallet" "InstallDir" $INSTDIR
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet" \
    "DisplayName" "${DISPLAYNAME} ${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet" \
    "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet" \
    "UninstallString" "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet" \
    "Publisher" "${COMPANY}"

  ; shortcuts — shown as "Cryptographic Triangles Tri7 ..." so the wallet is
  ; distinguishable from Cryptographic Triangles Classic wherever both are installed
  CreateDirectory "$SMPROGRAMS\${DISPLAYNAME}"
  ; legacy shortcut cleanup: upgrades over pre-weld installs must not leave
  ; launchers for exes that no longer ship (a stray follow_tip.exe on disk
  ; from an old install stays harmless, but its shortcut is gone)
  Delete "$SMPROGRAMS\${DISPLAYNAME}\tri7d daemon.lnk"
  Delete "$SMPROGRAMS\${DISPLAYNAME}\${DISPLAYNAME} node (staking).lnk"
  ; the previous display name ("Cryptographic Triangles") is replaced, not duplicated
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME} Wallet.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\tri7d daemon.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME} node (staking).lnk"
  ; Both pre-branding installers shared this folder and generic Uninstall.lnk.
  ; Preserve it while the other edition has a legacy launcher.
  IfFileExists "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" legacy_shared_done
  Delete "$SMPROGRAMS\${APPNAME}\Uninstall.lnk"
legacy_shared_done:
  RMDir "$SMPROGRAMS\${APPNAME}"
  Delete "$DESKTOP\${APPNAME} Wallet.lnk"
  Delete "$DESKTOP\${DISPLAYNAME} Wallet.lnk"
  ; the wallet shortcut opens THIS folder's wallet — it IS the node now
  CreateShortcut "$SMPROGRAMS\${DISPLAYNAME}\${DISPLAYNAME}.lnk" \
    "$INSTDIR\bin\tri7_wallet_gui.exe" '--wallet "$INSTDIR\wallet.dat"' \
    "$INSTDIR\bin\tri7_wallet_gui.exe" 0
  CreateShortcut "$SMPROGRAMS\${DISPLAYNAME}\Uninstall.lnk" \
    "$INSTDIR\uninstall.exe" "" "$INSTDIR" 0
  CreateShortcut "$DESKTOP\${DISPLAYNAME}.lnk" \
    "$INSTDIR\bin\tri7_wallet_gui.exe" '--wallet "$INSTDIR\wallet.dat"' \
    "$INSTDIR\bin\tri7_wallet_gui.exe" 0

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; EstimatedSize (KB, the unit Add/Remove Programs expects) measured from
  ; what this run ACTUALLY installed — not a stale constant. $0=size,
  ; $1=files, $2=dirs (FileFunc GetSize; recursion covers bin\ + node\).
  ; Runs after WriteUninstaller so the uninstaller itself is counted too.
  ; NOTE: on an upgrade over an existing folder this also counts
  ; pre-existing content (wallet.dat, chain store) — that IS ARP
  ; EstimatedSize semantics ("approximate size of the installed folder").
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet" \
    "EstimatedSize" "$0"
  Goto install_done
install_failed:
  SetErrorLevel 3
  Abort
install_done:
SectionEnd

Section "Uninstall"
  ; NEVER delete wallet.dat - it holds the operator's coins - and never
  ; delete triangles.conf (the operator's node settings: rpc credentials,
  ; transport choices). Only the programs and the re-downloadable chain
  ; store go.
  Delete "$INSTDIR\bin\tri7_wallet_gui.exe"
  ; legacy pre-weld installs may still carry these — clean them up
  Delete "$INSTDIR\bin\follow_tip.exe"
  Delete "$INSTDIR\bin\tri7.exe"
  Delete "$INSTDIR\bin\txhistory.exe"
  ; the bundled tor payload (re-downloadable, no user data inside)
  Delete "$INSTDIR\tor\tor.exe"
  Delete "$INSTDIR\tor\TOR-LICENSE.txt"
  RMDir "$INSTDIR\tor"
  ; the bundled i2pd payload (re-downloadable, no user data inside — the
  ; i2pd datadir with the tunnel keys lives under node\state\i2p, removed
  ; with the node state above; NOTE: deleting the keys dat changes the
  ; wallet's i2p address, same chain-store re-download class)
  Delete "$INSTDIR\i2pd\i2pd.exe"
  Delete "$INSTDIR\i2pd\I2PD-LICENSE.txt"
  RMDir /r "$INSTDIR\i2pd\certificates"
  RMDir "$INSTDIR\i2pd"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR\bin"
  RMDir /r "$INSTDIR\node\state"
  RMDir /r "$INSTDIR\node\index"
  Delete "$DESKTOP\${DISPLAYNAME}.lnk"
  Delete "$DESKTOP\${APPNAME} Wallet.lnk"
  Delete "$DESKTOP\${DISPLAYNAME} Wallet.lnk"
  RMDir /r "$SMPROGRAMS\${DISPLAYNAME}"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME} Wallet.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\tri7d daemon.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME} node (staking).lnk"
  ; Both pre-branding installers shared this folder and generic Uninstall.lnk.
  ; Preserve it while the other edition has a legacy launcher.
  IfFileExists "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" legacy_shared_done
  Delete "$SMPROGRAMS\${APPNAME}\Uninstall.lnk"
legacy_shared_done:
  RMDir "$SMPROGRAMS\${APPNAME}"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Tri7Wallet"
  DeleteRegKey HKCU "Software\Tri7Wallet"
SectionEnd
