; Termior Windows 安装包脚本（Inno Setup 6）。
; 由 scripts/package-release.ps1 在 release 打包时调用：
;   ISCC /DAppVersion=<version> /DAppArch=<x86_64|aarch64> packaging\windows\termior.iss
; 版本号必须通过 /DAppVersion 显式传入，与 Cargo.toml workspace 版本一致。

#define MyAppName "Termior"
#define MyAppPublisher "Termior Contributors"
#define MyAppURL "https://github.com/willmove/termior"

#ifndef AppVersion
#define AppVersion "0.0.0"
#endif

#ifndef AppArch
#define AppArch "x86_64"
#endif
#if AppArch == "aarch64"
#define WindowsArch "arm64"
#elif AppArch == "x86_64"
#define WindowsArch "x64compatible"
#else
#error Unsupported Termior architecture
#endif

[Setup]
AppId={{7C1E9A64-2B8D-4E05-A3F7-58C0D9E14B26}
AppName={#MyAppName}
AppVersion={#AppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=termior-{#AppVersion}-windows-{#AppArch}-setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed={#WindowsArch}
ArchitecturesInstallIn64BitMode={#WindowsArch}
UninstallDisplayIcon={app}\termior.ico

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; \
    GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\NOTICE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\RUST-STDLIB-COPYRIGHT.html"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\termior.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\termior-{#AppVersion}-windows-{#AppArch}\termior.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\termior.exe"; AppUserModelID: "Termior"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\termior.exe"; AppUserModelID: "Termior"; Tasks: desktopicon

[Run]
Filename: "{app}\termior.exe"; Description: "{cm:LaunchProgram,{#MyAppName}}"; \
    Flags: nowait postinstall skipifsilent
