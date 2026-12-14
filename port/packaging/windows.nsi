; Build through windows.py. All input and output names are local to its private build directory.
Unicode true
RequestExecutionLevel user
SetCompressor zlib
SetCompress force
CRCCheck force
ManifestDPIAware true
ShowInstDetails show
ShowUninstDetails show

!include MUI2.nsh
!include LogicLib.nsh
!include x64.nsh
!include FileFunc.nsh
!include WordFunc.nsh

!ifdef GUI
    !define COMPONENT "GUI"
    !define IMAGE "smd-gui.exe"
    !define WEBVIEW "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!else
    !define COMPONENT "CLI"
    !define IMAGE "smd.exe"
    !define ALIAS "suck-my-disk.exe"
!endif
!define TITLE "SuckMyDisk ${COMPONENT}"
!define ID "io.github.starkirby125918.smd.${COMPONENT}"
!define REGKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${ID}"
!define BASE "$LOCALAPPDATA\Programs\SuckMyDisk"
!define CLAIM ".smd-owner.ini"

Name "${TITLE} ${VERSION}"
OutFile "smd-package.exe"
InstallDir "${BASE}\${COMPONENT}"
VIProductVersion "${WINVERSION}"
VIAddVersionKey "ProductName" "${TITLE}"
VIAddVersionKey "FileDescription" "${TITLE} setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "SuckMyDisk contributors. MIT License."

!define MUI_ICON "product.ico"
!define MUI_UNICON "product.ico"
!define MUI_ABORTWARNING
!define MUI_LANGDLL_WINDOWTITLE "SuckMyDisk"
!define MUI_LANGDLL_INFO "Language / 语言"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "LICENSE.txt"
!ifdef GUI
    !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipInstalledDirectory
    !insertmacro MUI_PAGE_DIRECTORY
!endif
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

LangString Busy ${LANG_ENGLISH} "Close ${TITLE} and retry. If it is already closed, check file permissions."
LangString Busy ${LANG_SIMPCHINESE} "请退出 ${TITLE} 后重试。若已退出，请检查文件权限。"
LangString Unsafe ${LANG_ENGLISH} "Setup cannot verify the installation folder, shortcut or existing files. Check for modified files, links or an interrupted upgrade."
LangString Unsafe ${LANG_SIMPCHINESE} "无法核实安装目录、快捷方式或原有文件。请检查文件改动、目录链接或未完成的升级。"
LangString WrongOS ${LANG_ENGLISH} "This package requires x64 Windows."
LangString WrongOS ${LANG_SIMPCHINESE} "此安装包需要 x64 Windows。"
LangString Older ${LANG_ENGLISH} "A newer version is installed. Setup will keep it."
LangString Older ${LANG_SIMPCHINESE} "已安装更新的版本，将保留现有程序。"
LangString Failed ${LANG_ENGLISH} "Setup could not finish. Keep any backup beside the installation folder and check free space and permissions."
LangString Failed ${LANG_SIMPCHINESE} "安装未完成。请保留安装目录旁的备份，并检查可用空间与权限。"
LangString RemoveFailed ${LANG_ENGLISH} "Uninstall could not finish. Your scan history and personal files have been left alone."
LangString RemoveFailed ${LANG_SIMPCHINESE} "卸载未完成。扫描历史和个人文件均保留。"
!ifdef GUI
LangString Runtime ${LANG_ENGLISH} "Install Microsoft Edge WebView2 Runtime (Evergreen x64) first, then run setup again. You can obtain the offline installer from Microsoft. The CLI works without WebView2."
LangString Runtime ${LANG_SIMPCHINESE} "请从微软获取 Microsoft Edge WebView2 Runtime（常青版 x64）离线安装包，安装运行时后重试。命令行版无需 WebView2。"
!else
LangString PathFailed ${LANG_ENGLISH} "The user PATH is too long, malformed, or unavailable. Setup cannot safely update it."
LangString PathFailed ${LANG_SIMPCHINESE} "用户 PATH 过长、格式有误或无法访问。安装程序无法安全更新。"
!endif

Var Stage
Var Backup
Var MenuLink
Var NewLink
Var Upgrade
Var Fingerprint
Var LockHandle
Var ManifestHash
Var PreviousVersion
Var PreviousHash
Var ParentDir
Var UpdateFrom
Var WaitAttempts
!ifdef GUI
    Var Registered
!else
    Var PathOwner
    Var NewOwner
    Var PathLibrary
    Var ApplyPath
!endif

!macro Fail Message Code
    SetErrorLevel ${Code}
    MessageBox MB_OK|MB_ICONSTOP "$(${Message})" /SD IDOK
    Abort
!macroend

; Only empty directories and the exact files created by this component are removable.
!macro RemovePayload Folder
    Delete "${Folder}\${IMAGE}"
    !ifndef GUI
        Delete "${Folder}\${ALIAS}"
    !endif
    Delete "${Folder}\LICENSE.txt"
    Delete "${Folder}\Uninstall.exe"
    Delete "${Folder}\${CLAIM}"
!macroend

; Shared by installer and uninstaller. Scratch registers $0 through $8 are volatile.
!macro SafetyFunctions Prefix
Function ${Prefix}SafeDirectory
    Pop $0
    StrLen $1 "$0"
    ${If} $1 > 230
    ${OrIf} $1 < 4
        Goto bad
    ${EndIf}
    ; Only canonical drive-letter paths are valid. Reject network, device
    ; and relative paths, dot components and alternate data streams.
    StrCpy $2 "$0" 2 1
    StrCmp $2 ":\" 0 bad
    StrCpy $2 "$0" "" 2
    System::Call 'shlwapi::StrPBrkW(w r2,w ":*?<>|/") p.r3'
    StrCmp $3 0 0 bad
    System::Call 'kernel32::GetFullPathNameW(w r0,i 1024,w .r2,p 0) i.r3'
    StrCmp $3 $1 0 bad
    StrCmpS $2 $0 0 bad
    ${GetRoot} "$0" $1
    StrLen $2 "$1"
    StrCmp $2 2 0 bad
    System::Call 'kernel32::GetDriveTypeW(w "$1\") i.r2'
    StrCmp $2 3 0 bad
    loop:
        StrCmp $0 "$1" ok
        StrCmp $0 "" bad
        StrCpy $2 "$0" 1 -1
        StrCmp $2 "." bad
        StrCmp $2 " " bad
        StrCmp $2 "\" bad
        System::Call 'kernel32::GetFileAttributesW(w r0) i.r2 ?e'
        Pop $3
        ${If} $2 = -1
            ; A missing component is allowed only for a subsequent CreateDirectory.
            ${If} $3 != 2
            ${AndIf} $3 != 3
                Goto bad
            ${EndIf}
        ${Else}
            IntOp $2 $2 & 0x441450
            StrCmp $2 16 0 bad
        ${EndIf}
        ${GetParent} "$0" $0
        Goto loop
    bad:
        !insertmacro Fail Unsafe 2
    ok:
FunctionEnd

; CryptoAPI hashes the exact opened file. Refuse read-only, reparse and
; offline objects as well as empty files and >64 MiB inputs.
Function ${Prefix}HashFile
    Pop $0
    StrCpy $Fingerprint ""
    System::Call 'kernel32::GetFileAttributesW(w r0) i.r1'
    IntOp $1 $1 & 0x441451
    StrCmp $1 0 0 done
    System::Call 'kernel32::CreateFileW(w r0,i 0x80000000,i 1,p 0,i 3,i 0x00200000,p 0) p.r1'
    StrCmp $1 -1 done
    System::Call 'kernel32::GetFileSize(p r1,*i .r3) i.r2'
    StrCmp $3 0 0 close
    ${If} $2 < 1
    ${OrIf} $2 > 67108864
        Goto close
    ${EndIf}
    System::Alloc $2
    Pop $3
    StrCmp $3 0 close
    System::Call 'kernel32::ReadFile(p r1,p r3,i r2,*i .r4,p 0) i.r5'
    StrCmp $5 0 free
    StrCmp $2 $4 0 free
    System::Alloc 32
    Pop $6
    StrCmp $6 0 free
    System::Call 'crypt32::CryptHashCertificate2(w "SHA256",i 0,p 0,p r3,i r2,p r6,*i 32) i.r5'
    StrCmp $5 0 freehash
    System::Call 'crypt32::CryptBinaryToStringW(p r6,i 32,i 0x4000000c,w .r7,*i 65) i.r5'
    StrCmp $5 0 freehash
    StrLen $8 $7
    StrCmp $8 64 0 freehash
    StrCpy $Fingerprint $7
    freehash:
        System::Free $6
    free:
        System::Free $3
    close:
        System::Call 'kernel32::CloseHandle(p r1)'
    done:
FunctionEnd

Function ${Prefix}CheckInstalled
    ReadRegStr $0 HKCU "${REGKEY}" "InstallLocation"
    StrCmp $0 "$INSTDIR" 0 bad
    ReadRegStr $0 HKCU "${REGKEY}" "DisplayName"
    StrCmp $0 "${TITLE}" 0 bad
    ReadRegStr $0 HKCU "${REGKEY}" "DisplayIcon"
    StrCmp $0 "$INSTDIR\${IMAGE}" 0 bad
    ReadRegStr $0 HKCU "${REGKEY}" "UninstallString"
    StrCmp $0 '"$INSTDIR\Uninstall.exe"' 0 bad
    ReadRegStr $0 HKCU "${REGKEY}" "QuietUninstallString"
    StrCmp $0 '"$INSTDIR\Uninstall.exe" /S' 0 bad
    ReadRegDWORD $0 HKCU "${REGKEY}" "NoModify"
    StrCmp $0 1 0 bad
    ReadRegDWORD $0 HKCU "${REGKEY}" "NoRepair"
    StrCmp $0 1 0 bad
    ; The marker itself is part of the inventory. Reject edits to either copy
    ; before trusting its file hashes or touching the registration.
    Push "$INSTDIR\${CLAIM}"
    Call ${Prefix}HashFile
    StrCmp $Fingerprint "" bad
    ReadRegStr $PreviousHash HKCU "${REGKEY}" "ManifestSHA256"
    StrCmp $Fingerprint $PreviousHash 0 bad
    StrCmp $UpdateFrom "" +2
    StrCmp $PreviousHash $UpdateFrom 0 bad
    ReadINIStr $0 "$INSTDIR\${CLAIM}" "Package" "Owner"
    StrCmp $0 "${ID}" 0 bad
    ReadINIStr $PreviousVersion "$INSTDIR\${CLAIM}" "Package" "Version"
    StrCmp $PreviousVersion "" bad
    ReadRegStr $0 HKCU "${REGKEY}" "DisplayVersion"
    StrCmp $0 $PreviousVersion 0 bad
    !if "${Prefix}" == "un."
        ; A stale uninstaller copied from another release must not remove a newer one.
        StrCmp $PreviousVersion "${VERSION}" 0 bad
    !endif
    ; A running image or any conflicting open handle must leave the current version untouched.
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\${IMAGE}",i 0xc0000000,i 0,p 0,i 3,i 0x00200000,p 0) p.r0'
    ${If} $0 = -1
        !insertmacro Fail Busy 32
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r0)'
    !insertmacro MatchFile "${Prefix}" "${IMAGE}" "$INSTDIR\${IMAGE}"
    !ifndef GUI
        ReadINIStr $PathOwner "$INSTDIR\${CLAIM}" "Package" "PathOwner"
        StrCmp $PathOwner "" legacy
        StrLen $0 $PathOwner
        StrCmp $0 1 0 bad
        System::Call 'shlwapi::StrPBrkW(w "$PathOwner",w "01234") p.r0'
        StrCmp $0 0 bad
        System::Call 'kernel32::CreateFileW(w "$INSTDIR\${ALIAS}",i 0xc0000000,i 0,p 0,i 3,i 0x00200000,p 0) p.r0'
        ${If} $0 = -1
            !insertmacro Fail Busy 32
        ${EndIf}
        System::Call 'kernel32::CloseHandle(p r0)'
        !insertmacro MatchFile "${Prefix}" "${ALIAS}" "$INSTDIR\${ALIAS}"
        Goto aliasDone
        legacy:
            ; 0.3 did not install an alias and never owned a PATH entry.
            !if "${Prefix}" == "un."
                Goto bad
            !else
                IfFileExists "$INSTDIR\${ALIAS}" bad
                StrCpy $PathOwner 0
            !endif
        aliasDone:
    !endif
    !insertmacro MatchFile "${Prefix}" "LICENSE.txt" "$INSTDIR\LICENSE.txt"
    !insertmacro MatchFile "${Prefix}" "Uninstall.exe" "$INSTDIR\Uninstall.exe"
    IfFileExists "$MenuLink" 0 done
    !insertmacro MatchFile "${Prefix}" "Shortcut" "$MenuLink"
    Goto done
    bad:
        !insertmacro Fail Unsafe 2
    done:
FunctionEnd
!macroend

!macro MatchFile Prefix Key Path
    Push "${Path}"
    Call ${Prefix}HashFile
    StrCmp $Fingerprint "" bad
    ReadINIStr $0 "$INSTDIR\${CLAIM}" "SHA256" "${Key}"
    StrCmp $Fingerprint $0 0 bad
!macroend

!insertmacro SafetyFunctions ""
!insertmacro SafetyFunctions "un."

!macro InitPaths Prefix
    SetShellVarContext current
    SetRegView 64
    !ifdef GUI
        ; A fresh GUI install may use the directory page or NSIS's final
        ; /D= argument. Upgrades and uninstall always recheck the registration.
        ReadRegStr $Registered HKCU "${REGKEY}" "InstallLocation"
        ${If} $Registered != ""
            StrCpy $INSTDIR "$Registered"
        ${Else}
            !if "${Prefix}" == "un."
                !insertmacro Fail Unsafe 2
            !endif
        ${EndIf}
    !else
        ; The PATH entry always names the fixed per-user CLI directory.
        StrCpy $INSTDIR "${BASE}\${COMPONENT}"
        StrCpy $PathOwner 0
    !endif
    StrCpy $MenuLink "$SMPROGRAMS\${TITLE}.lnk"
    Push "$INSTDIR"
    Call ${Prefix}SafeDirectory
    ${GetParent} "$INSTDIR" $ParentDir
    Push "$SMPROGRAMS"
    Call ${Prefix}SafeDirectory
!macroend

!ifdef GUI
Function SkipInstalledDirectory
    StrCmp $Registered "" +2
    Abort
FunctionEnd

; NSIS accepts a final, unquoted /D=... including spaces. Process launchers
; such as PowerShell can quote the entire argument. Read both spellings before
; NSIS sanitization so invalid input is rejected instead of redirected.
Function InitialDirectory
    System::Call 'kernel32::GetCommandLineW() p.r0'
    System::Call 'kernel32::lstrlenW(p r0) i.r1'
    ${If} $1 >= 1024
        !insertmacro Fail Unsafe 2
    ${EndIf}
    System::Call 'shlwapi::StrStrW(p r0,w " /D=") p.r1'
    ${If} $1 != 0
        System::Call 'kernel32::lstrcpynW(w .r2,p r1,i 1024)'
        StrCpy $INSTDIR $2 "" 4
    ${Else}
        StrCpy $2 ' $\"/D='
        System::Call 'shlwapi::StrStrW(p r0,w r2) p.r1'
        ${If} $1 != 0
            System::Call 'kernel32::lstrcpynW(w .r2,p r1,i 1024)'
            StrCpy $3 $2 1 -1
            ${If} $3 != '"'
                !insertmacro Fail Unsafe 2
            ${EndIf}
            StrCpy $INSTDIR $2 -1 5
        ${EndIf}
    ${EndIf}
FunctionEnd
!endif

!ifndef GUI
; Load only the embedded, hashed DLL in this process's private plugin folder.
; Pin the file against writes/deletes until LoadLibraryExW has mapped it.
!macro PreparePath Prefix Remove
    StrCpy $9 -1
    StrCpy $PathLibrary 0
    InitPluginsDir
    Push "$PLUGINSDIR"
    Call ${Prefix}SafeDirectory
    ClearErrors
    SetOverwrite off
    File "/oname=$PLUGINSDIR\smd-path.dll" "smd-path.dll"
    SetOverwrite on
    IfErrors pathError
    System::Call 'kernel32::CreateFileW(w "$PLUGINSDIR\smd-path.dll",i 0x80000000,i 1,p 0,i 3,i 0x00200000,p 0) p.r9'
    StrCmp $9 -1 pathError
    Push "$PLUGINSDIR\smd-path.dll"
    Call ${Prefix}HashFile
    StrCmp $Fingerprint "${PATHHASH}" 0 pathError
    ; LOAD_LIBRARY_SEARCH_SYSTEM32 for dependencies.
    System::Call 'kernel32::LoadLibraryExW(w "$PLUGINSDIR\smd-path.dll",p 0,i 0x800) p.r0'
    System::Call 'kernel32::CloseHandle(p r9)'
    StrCpy $9 -1
    StrCmp $0 0 pathError
    StrCpy $PathLibrary $0
    System::Call 'kernel32::GetProcAddress(p r0,m "PlanPath") p.r1'
    System::Call 'kernel32::GetProcAddress(p r0,m "ApplyPath") p.r2'
    StrCmp $1 0 pathError
    StrCmp $2 0 pathError
    StrCpy $ApplyPath $2
    System::Call '::$1(w "$INSTDIR",i $PathOwner,i ${Remove}) i.r0'
    StrCmp $0 -1 pathError
    StrCpy $NewOwner $0
    Goto pathReady
    pathError:
        ${If} $9 != -1
            System::Call 'kernel32::CloseHandle(p r9)'
        ${EndIf}
        ${If} $PathLibrary != 0
            System::Call 'kernel32::FreeLibrary(p $PathLibrary)'
        ${EndIf}
        !insertmacro Fail PathFailed 1603
    pathReady:
!macroend

!macro UpdatePath Undo ErrorLabel
    System::Call '::$ApplyPath(i ${Undo}) i.r0'
    StrCmp $0 0 ${ErrorLabel}
    ${If} $0 == 2
        SendMessage 0xffff 0x001a 0 "STR:Environment" /TIMEOUT=2000
    ${EndIf}
!macroend

!macro ReleasePath
    System::Call 'kernel32::FreeLibrary(p $PathLibrary)'
!macroend
!endif

!macro SingleInstance
    ; The OS closes this handle on exit, including on abort or a crash.
    System::Call 'kernel32::CreateMutexW(p 0,i 0,w "Local\${ID}.setup") p.r0 ?e'
    Pop $1
    StrCpy $LockHandle $0
    ${If} $LockHandle = 0
    ${OrIf} $1 = 183
        !insertmacro Fail Busy 32
    ${EndIf}
!macroend

; Updates must stay in the original per-user profile. The caller has checked
; Explorer's SID, session and integrity. Reject unintended elevation here too.
; Accept just one fixed command grammar, never a destination from the updater.
Function UpdateMode
    StrCpy $UpdateFrom ""
    ${GetParameters} $0
    System::Call 'shlwapi::StrStrIW(w r0,w "/SMDUPDATE") p.r1'
    StrCmp $1 0 done
    IfSilent 0 invalid
    StrCpy $1 "$0" 14
    StrCmpS $1 "/S /SMDUPDATE=" 0 invalid
    StrCpy $UpdateFrom "$0" "" 14
    StrLen $1 "$UpdateFrom"
    StrCmp $1 64 0 invalid
    ; The installer mutex is held during the bounded wait, so two automatic
    ; updates cannot race. The caller may still be shutting down. Revalidate
    ; the complete inventory after it is gone.
    ReadRegStr $1 HKCU "${REGKEY}" "ManifestSHA256"
    StrCmp $1 $UpdateFrom 0 invalid
    IfFileExists "$INSTDIR\${IMAGE}" 0 invalid
    System::Call 'shell32::IsUserAnAdmin() i.r1'
    StrCmp $1 0 0 elevated
    StrCpy $WaitAttempts 300
    waiting:
        System::Call 'kernel32::CreateFileW(w "$INSTDIR\${IMAGE}",i 0xc0000000,i 0,p 0,i 3,i 0x00200000,p 0) p.r0'
        ${If} $0 != -1
            System::Call 'kernel32::CloseHandle(p r0)'
            !ifndef GUI
                System::Call 'kernel32::CreateFileW(w "$INSTDIR\${ALIAS}",i 0xc0000000,i 0,p 0,i 3,i 0x00200000,p 0) p.r0'
                StrCmp $0 -1 retry
                System::Call 'kernel32::CloseHandle(p r0)'
            !endif
            Goto done
        ${EndIf}
    !ifndef GUI
        retry:
    !endif
        Sleep 100
        IntOp $WaitAttempts $WaitAttempts - 1
        StrCmp $WaitAttempts 0 0 waiting
        !insertmacro Fail Busy 32
    elevated:
        !insertmacro Fail Unsafe 5
    invalid:
        !insertmacro Fail Unsafe 2
    done:
FunctionEnd

Function .onInit
    !insertmacro MUI_LANGDLL_DISPLAY
    ${IfNot} ${IsNativeAMD64}
        !insertmacro Fail WrongOS 1633
    ${EndIf}
    !ifdef GUI
        Call InitialDirectory
    !endif
    !insertmacro InitPaths ""
    !insertmacro SingleInstance
    Call UpdateMode
    !ifdef GUI
        ; 32-bit registry view maps HKLM\Software to WOW6432Node on x64 Windows.
        SetRegView 32
        ReadRegStr $0 HKLM "${WEBVIEW}" "pv"
        ReadRegStr $1 HKCU "${WEBVIEW}" "pv"
        SetRegView 64
        ${If} $0 == ""
        ${OrIf} $0 == "0.0.0.0"
            ${If} $1 == ""
            ${OrIf} $1 == "0.0.0.0"
                !insertmacro Fail Runtime 1603
            ${EndIf}
        ${EndIf}
    !endif
FunctionEnd

Function un.onInit
    !insertmacro InitPaths "un."
    !insertmacro SingleInstance
    ReadINIStr $0 "$INSTDIR\${CLAIM}" "Package" "Language"
    ${If} $0 == ${LANG_SIMPCHINESE}
    ${OrIf} $0 == ${LANG_ENGLISH}
        StrCpy $LANGUAGE $0
    ${EndIf}
FunctionEnd

!macro Record File
    Push "$Stage\${File}"
    Call HashFile
    StrCmp $Fingerprint "" stageFailed
    ClearErrors
    WriteINIStr "$Stage\${CLAIM}" "SHA256" "${File}" "$Fingerprint"
    IfErrors stageFailed
!macroend

!macro Unregister
    !define /redef KEY "${REGKEY}"
    DeleteRegValue HKCU "${KEY}" "DisplayName"
    DeleteRegValue HKCU "${KEY}" "DisplayVersion"
    DeleteRegValue HKCU "${KEY}" "InstallLocation"
    DeleteRegValue HKCU "${KEY}" "DisplayIcon"
    DeleteRegValue HKCU "${KEY}" "UninstallString"
    DeleteRegValue HKCU "${KEY}" "QuietUninstallString"
    DeleteRegValue HKCU "${KEY}" "NoModify"
    DeleteRegValue HKCU "${KEY}" "NoRepair"
    DeleteRegValue HKCU "${KEY}" "ManifestSHA256"
    DeleteRegKey /ifempty HKCU "${KEY}"
    !undef KEY
!macroend

Section "Install"
    !insertmacro InitPaths ""
    StrCpy $Upgrade 0
    StrCpy $NewLink 0
    IfFileExists "$INSTDIR\." existing
    StrCmp $UpdateFrom "" 0 conflict
    IfFileExists "$MenuLink" conflict
    ; An unrelated registration must never be overwritten or removed.
    System::Call 'advapi32::RegOpenKeyExW(p 0x80000001,w "${REGKEY}",i 0,i 0x20119,*p .r0) i.r1'
    StrCmp $1 2 ready
    StrCmp $1 3 ready
    StrCmp $1 0 0 conflict
    System::Call 'advapi32::RegCloseKey(p r0)'
    Goto conflict
    existing:
        Call CheckInstalled
        ; Do not move a folder containing anything outside our inventory.
        ClearErrors
        FindFirst $0 $1 "$INSTDIR\*"
        IfErrors conflict
        scan:
            StrCmp $1 "" listed
            StrCmp $1 "." next
            StrCmp $1 ".." next
            StrCmp $1 "${IMAGE}" next
            !ifndef GUI
                StrCmp $1 "${ALIAS}" next
            !endif
            StrCmp $1 "Uninstall.exe" next
            StrCmp $1 "LICENSE.txt" next
            StrCmp $1 "${CLAIM}" next
            FindClose $0
            Goto conflict
        next:
            FindNext $0 $1
            Goto scan
        listed:
            FindClose $0
        ReadINIStr $0 "$INSTDIR\${CLAIM}" "Package" "Rank"
        StrCmp $0 "" conflict
        ${VersionCompare} "$0" "${RANK}" $1
        ${If} $1 == 1
            !insertmacro Fail Older 1638
        ${EndIf}
        ; Normal interactive setup still permits repairing the same version.
        StrCmp $UpdateFrom "" +2
        StrCmp $1 2 0 conflict
        StrCpy $Upgrade 1
        Goto ready
    conflict:
        !insertmacro Fail Unsafe 2

    ready:
        !ifndef GUI
            !insertmacro PreparePath "" 0
        !endif
        ClearErrors
        ; Stage and backup must be siblings of a custom GUI installation,
        ; even on a different volume. Never remove a custom parent directory.
        StrLen $0 $ParentDir
        ${If} $0 > 2
            CreateDirectory "$ParentDir"
            IfErrors fail
            Push "$ParentDir"
            Call SafeDirectory
        ${EndIf}
        System::Call 'kernel32::GetCurrentProcessId() i.r0'
        StrCpy $Stage "$ParentDir\.${COMPONENT}.new-$0"
        StrCpy $Backup "$ParentDir\.${COMPONENT}.old-$0"
        System::Call 'kernel32::CreateDirectoryW(w "$Stage",p 0) i.r0'
        StrCmp $0 0 fail
        ClearErrors
        SetOutPath "$Stage"
        IfErrors stageFailed
        SetOverwrite off
        File "${IMAGE}"
        File "LICENSE.txt"
        WriteUninstaller "$Stage\Uninstall.exe"
        IfErrors stageFailed
        WriteINIStr "$Stage\${CLAIM}" "Package" "Owner" "${ID}"
        WriteINIStr "$Stage\${CLAIM}" "Package" "Language" "$LANGUAGE"
        WriteINIStr "$Stage\${CLAIM}" "Package" "Rank" "${RANK}"
        WriteINIStr "$Stage\${CLAIM}" "Package" "Version" "${VERSION}"
        IfErrors stageFailed
        !insertmacro Record "${IMAGE}"
        StrCmp $Fingerprint "${APPHASH}" 0 stageFailed
        !ifndef GUI
            ; A second real PE works with both cmd.exe and PowerShell without
            ; a launcher script, execution-policy changes or another process.
            System::Call 'kernel32::CopyFileW(w "$Stage\${IMAGE}",w "$Stage\${ALIAS}",i 1) i.r0'
            StrCmp $0 0 stageFailed
            !insertmacro Record "${ALIAS}"
            StrCmp $Fingerprint "${APPHASH}" 0 stageFailed
            WriteINIStr "$Stage\${CLAIM}" "Package" "PathOwner" "$NewOwner"
            IfErrors stageFailed
        !endif
        !insertmacro Record "LICENSE.txt"
        StrCmp $Fingerprint "${LICENSEHASH}" 0 stageFailed
        !insertmacro Record "Uninstall.exe"
        SetOutPath "$TEMP"

        ${If} $Upgrade == 1
            Call CheckInstalled
            ClearErrors
            Rename "$INSTDIR" "$Backup"
            IfErrors stageFailed
        ${EndIf}
        ClearErrors
        Rename "$Stage" "$INSTDIR"
        IfErrors restore
        ; Set the link's working directory without changing the installer's
        ; current directory. A Shell helper inheriting it can block rollback.
        StrCpy $OUTDIR "$INSTDIR"
        ${If} $Upgrade == 1
            IfFileExists "$MenuLink" retained
        ${EndIf}
        ClearErrors
        !ifdef GUI
            CreateShortcut "$INSTDIR\start.new.lnk" "$INSTDIR\${IMAGE}"
        !else
            ; The shortcut works even before a new terminal picks up PATH.
            CreateShortcut "$INSTDIR\start.new.lnk" "$SYSDIR\cmd.exe" '/D /K .\smd.exe --help' "$INSTDIR\${IMAGE}"
        !endif
        IfErrors rollback
        Rename "$INSTDIR\start.new.lnk" "$MenuLink"
        IfErrors rollback
        StrCpy $NewLink 1
    retained:
        Push "$MenuLink"
        Call HashFile
        StrCmp $Fingerprint "" rollback
        ClearErrors
        WriteINIStr "$INSTDIR\${CLAIM}" "SHA256" "Shortcut" "$Fingerprint"
        IfErrors rollback
        Push "$INSTDIR\${CLAIM}"
        Call HashFile
        StrCmp $Fingerprint "" rollback
        StrCpy $ManifestHash $Fingerprint
        ClearErrors
        WriteRegStr HKCU "${REGKEY}" "DisplayName" "${TITLE}"
        WriteRegStr HKCU "${REGKEY}" "InstallLocation" "$INSTDIR"
        WriteRegStr HKCU "${REGKEY}" "DisplayIcon" "$INSTDIR\${IMAGE}"
        WriteRegStr HKCU "${REGKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
        WriteRegStr HKCU "${REGKEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
        WriteRegDWORD HKCU "${REGKEY}" "NoModify" 1
        WriteRegDWORD HKCU "${REGKEY}" "NoRepair" 1
        IfErrors rollback
        WriteRegStr HKCU "${REGKEY}" "DisplayVersion" "${VERSION}"
        IfErrors rollback
        WriteRegStr HKCU "${REGKEY}" "ManifestSHA256" "$ManifestHash"
        IfErrors rollback
        !ifndef GUI
            ; Last fallible commit step. A concurrent PATH edit aborts the
            ; operation and restores the previous package and registration.
            !insertmacro UpdatePath 0 rollback
            !insertmacro ReleasePath
        !endif
        ${If} $Upgrade == 1
            !insertmacro RemovePayload "$Backup"
            RMDir "$Backup"
        ${EndIf}
        Goto done

    rollback:
        SetOutPath "$TEMP"
        ${If} $NewLink == 1
            Delete "$MenuLink"
        ${EndIf}
        ${If} $Upgrade == 0
            !insertmacro Unregister
        ${Else}
            WriteRegStr HKCU "${REGKEY}" "DisplayVersion" "$PreviousVersion"
            WriteRegStr HKCU "${REGKEY}" "ManifestSHA256" "$PreviousHash"
        ${EndIf}
        ; A Shell helper can still have the link open briefly.
        StrCpy $0 20
    rollbackRename:
        ClearErrors
        Rename "$INSTDIR" "$Stage"
        IfErrors 0 restore
        IntOp $0 $0 - 1
        StrCmp $0 0 fail
        Sleep 100
        Goto rollbackRename
    restore:
        ${If} $Upgrade == 1
            ClearErrors
            Rename "$Backup" "$INSTDIR"
            IfErrors fail
        ${EndIf}
    stageFailed:
        SetOutPath "$TEMP"
        Delete "$Stage\start.new.lnk"
        !insertmacro RemovePayload "$Stage"
        RMDir "$Stage"
    fail:
        !ifndef GUI
            !insertmacro ReleasePath
        !endif
        !insertmacro Fail Failed 1603
    done:
SectionEnd

Section "Uninstall"
    !insertmacro InitPaths "un."
    Call un.CheckInstalled
    !ifndef GUI
        !insertmacro PreparePath "un." 1
        !insertmacro UpdatePath 0 pathConflict
    !endif
    SetOutPath "$TEMP"
    ClearErrors
    !insertmacro RemovePayload "$INSTDIR"
    IfErrors removeError
    IfFileExists "$MenuLink" 0 unreg
    Delete "$MenuLink"
    IfErrors removeError
    unreg:
        !insertmacro Unregister
        RMDir "$INSTDIR"
        !ifndef GUI
            !insertmacro ReleasePath
            RMDir "${BASE}"
        !endif
        Goto done
    removeError:
        !ifndef GUI
            !insertmacro UpdatePath 1 pathConflict
            pathConflict:
            !insertmacro ReleasePath
        !endif
        !insertmacro Fail RemoveFailed 1603
    done:
SectionEnd
