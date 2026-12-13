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
LangString Failed ${LANG_ENGLISH} "Setup could not finish. Keep any backup folder in $LOCALAPPDATA\Programs\SuckMyDisk and check free space and permissions."
LangString Failed ${LANG_SIMPCHINESE} "安装未完成。请保留 $LOCALAPPDATA\Programs\SuckMyDisk 中的备份目录，并检查可用空间与权限。"
LangString RemoveFailed ${LANG_ENGLISH} "Uninstall could not finish. Your scan history and personal files have been left alone."
LangString RemoveFailed ${LANG_SIMPCHINESE} "卸载未完成。扫描历史和个人文件均保留。"
!ifdef GUI
LangString Runtime ${LANG_ENGLISH} "Install Microsoft Edge WebView2 Runtime (Evergreen x64) first, then run setup again. You can obtain the offline installer from Microsoft. The CLI works without WebView2."
LangString Runtime ${LANG_SIMPCHINESE} "请从微软获取 Microsoft Edge WebView2 Runtime（常青版 x64）离线安装包，安装运行时后重试。命令行版无需 WebView2。"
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

!macro Fail Message Code
    SetErrorLevel ${Code}
    MessageBox MB_OK|MB_ICONSTOP "$(${Message})" /SD IDOK
    Abort
!macroend

; Only empty directories and the exact files created by this component are removable.
!macro RemovePayload Folder
    Delete "${Folder}\${IMAGE}"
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
        Goto bad
    ${EndIf}
    ${GetRoot} "$0" $1
    StrCmp $1 "" bad
    System::Call 'kernel32::GetDriveTypeW(w "$1\") i.r2'
    StrCmp $2 3 0 bad
    loop:
        StrCmp $0 "$1" ok
        StrCmp $0 "" bad
        System::Call 'kernel32::GetFileAttributesW(w r0) i.r2 ?e'
        Pop $3
        ${If} $2 = -1
            ; A missing component is allowed only for a subsequent CreateDirectory.
            ${If} $3 != 2
            ${AndIf} $3 != 3
                Goto bad
            ${EndIf}
        ${Else}
            IntOp $2 $2 & 0x410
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
    ; Ignore /D and never use registry or command-line paths as write destinations.
    StrCpy $INSTDIR "${BASE}\${COMPONENT}"
    StrCpy $MenuLink "$SMPROGRAMS\${TITLE}.lnk"
    Push "$INSTDIR"
    Call ${Prefix}SafeDirectory
    Push "$SMPROGRAMS"
    Call ${Prefix}SafeDirectory
!macroend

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

Function .onInit
    !insertmacro MUI_LANGDLL_DISPLAY
    ${IfNot} ${IsNativeAMD64}
        !insertmacro Fail WrongOS 1633
    ${EndIf}
    !insertmacro InitPaths ""
    !insertmacro SingleInstance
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
        StrCpy $Upgrade 1
        Goto ready
    conflict:
        !insertmacro Fail Unsafe 2

    ready:
        ClearErrors
        CreateDirectory "${BASE}"
        IfErrors fail
        Push "${BASE}"
        Call SafeDirectory
        System::Call 'kernel32::GetCurrentProcessId() i.r0'
        StrCpy $Stage "${BASE}\.${COMPONENT}.new-$0"
        StrCpy $Backup "${BASE}\.${COMPONENT}.old-$0"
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
        !insertmacro Record "LICENSE.txt"
        StrCmp $Fingerprint "${LICENSEHASH}" 0 stageFailed
        !insertmacro Record "Uninstall.exe"
        SetOutPath "${BASE}"

        ${If} $Upgrade == 1
            Call CheckInstalled
            ClearErrors
            Rename "$INSTDIR" "$Backup"
            IfErrors stageFailed
        ${EndIf}
        ClearErrors
        Rename "$Stage" "$INSTDIR"
        IfErrors restore
        SetOutPath "$INSTDIR"
        ${If} $Upgrade == 1
            IfFileExists "$MenuLink" retained
        ${EndIf}
        ClearErrors
        !ifdef GUI
            CreateShortcut "$INSTDIR\start.new.lnk" "$INSTDIR\${IMAGE}"
        !else
            ; The prompt stays open in this directory. No changes to PATH.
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
        ${If} $Upgrade == 1
            !insertmacro RemovePayload "$Backup"
            RMDir "$Backup"
        ${EndIf}
        Goto done

    rollback:
        SetOutPath "${BASE}"
        ${If} $NewLink == 1
            Delete "$MenuLink"
        ${EndIf}
        ${If} $Upgrade == 0
            !insertmacro Unregister
        ${Else}
            WriteRegStr HKCU "${REGKEY}" "DisplayVersion" "$PreviousVersion"
            WriteRegStr HKCU "${REGKEY}" "ManifestSHA256" "$PreviousHash"
        ${EndIf}
        ClearErrors
        Rename "$INSTDIR" "$Stage"
        IfErrors fail
    restore:
        ${If} $Upgrade == 1
            ClearErrors
            Rename "$Backup" "$INSTDIR"
            IfErrors fail
        ${EndIf}
    stageFailed:
        SetOutPath "${BASE}"
        Delete "$Stage\start.new.lnk"
        !insertmacro RemovePayload "$Stage"
        RMDir "$Stage"
    fail:
        !insertmacro Fail Failed 1603
    done:
SectionEnd

Section "Uninstall"
    !insertmacro InitPaths "un."
    Call un.CheckInstalled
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
        RMDir "${BASE}"
        Goto done
    removeError:
        !insertmacro Fail RemoveFailed 1603
    done:
SectionEnd
