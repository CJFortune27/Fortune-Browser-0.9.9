#define AppName "Fortune Browser"
#define AppVersion "1.0.0 Preview"
#define PackageDir GetEnv("FORTUNE_PACKAGE_DIR")
#define OutputDir GetEnv("FORTUNE_OUTPUT_DIR")

[Setup]
; No cambies este AppId en futuras versiones: permite actualizar esta instalación.
AppId={{8E58DC7C-6D22-4F91-9E9B-4ACB2F4E0C1A}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Fortune Browser Project
AppSupportURL=https://github.com/CJFortune27/Fortune-Browser-0.9.9
DefaultDirName={localappdata}\Programs\Fortune Browser
DefaultGroupName=Fortune Browser
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
UsePreviousAppDir=yes
CloseApplications=yes
RestartApplications=no
Uninstallable=yes
UninstallDisplayName={#AppName} {#AppVersion}
UninstallDisplayIcon={app}\FortuneBrowser.exe
SetupIconFile=codigo\src\fortune.ico
OutputDir={#OutputDir}
OutputBaseFilename=FortuneBrowser-1.0.0-Preview-Windows-x64-Setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "Crear un acceso directo en el escritorio"; GroupDescription: "Accesos directos:"; Flags: unchecked

[Files]
Source: "{#PackageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Fortune Browser"; Filename: "{app}\FortuneBrowser.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Fortune Browser"; Filename: "{app}\FortuneBrowser.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\FortuneBrowser.exe"; Description: "Iniciar Fortune Browser"; Flags: nowait postinstall skipifsilent
