; Installer Windows, dibuat lewat scripts/package.ps1. Dipasang untuk satu pengguna, tanpa hak admin.
#ifndef Version
  #error Jalankan lewat scripts/package.ps1
#endif

[Setup]
; Dipakai juga di src/desktop.rs. Jangan diganti: Windows mengenali pemasangan lama dari sini.
AppId={{7D0B6C52-3E0B-4C52-9A35-5C1F3A8E6B21}
AppName=AmbisRouter
AppVersion={#Version}
AppPublisher=ANAK-AMBIS
AppPublisherURL=https://github.com/ANAK-AMBIS/AmbisRouter
VersionInfoVersion={#Version}
UninstallDisplayName=AmbisRouter
UninstallDisplayIcon={app}\ambis-router.exe
DefaultDirName={autopf}\AmbisRouter
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableDirPage=auto
; Memasang ulang tidak menyalakan lagi autostart yang sudah dimatikan pengguna.
UsePreviousTasks=no
; Aplikasi ditutup dengan rapi lewat perintah quit di bawah.
CloseApplications=no
SetupIconFile=..\assets\ambis-router.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Output}
OutputBaseFilename=AmbisRouter-Setup-{#Version}

[Messages]
SetupAppTitle=Pasang
SetupWindowTitle=Pasang %1
UninstallAppTitle=Hapus
UninstallAppFullTitle=Hapus %1
ButtonBack=< &Kembali
ButtonNext=&Lanjut >
ButtonInstall=&Pasang
ButtonCancel=Batal
ButtonFinish=&Selesai
ButtonBrowse=&Pilih...
ButtonWizardBrowse=P&ilih...
ExitSetupTitle=Batalkan pemasangan
ExitSetupMessage=AmbisRouter belum selesai dipasang.%n%nBatalkan sekarang?
WizardSelectDir=Pilih folder
SelectDirDesc=Di mana AmbisRouter dipasang?
SelectDirLabel3=AmbisRouter akan dipasang di folder ini.
SelectDirBrowseLabel=Tekan Lanjut untuk meneruskan, atau Pilih untuk memakai folder lain.
WizardSelectTasks=Pilihan tambahan
SelectTasksDesc=Apa lagi yang perlu disiapkan?
SelectTasksLabel2=Centang yang diinginkan, lalu tekan Pasang.
WizardInstalling=Memasang
InstallingLabel=Tunggu sebentar, AmbisRouter sedang dipasang.
FinishedHeadingLabel=AmbisRouter sudah terpasang
FinishedLabel=Dashboard terbuka di browser saat AmbisRouter dijalankan. Setelah itu ikonnya ada di dekat jam.
FinishedLabelNoIcons=AmbisRouter sudah terpasang di komputer ini.
ClickFinish=Tekan Selesai untuk menutup.
StatusExtractFiles=Menyalin file...
StatusCreateIcons=Membuat pintasan...
StatusUninstalling=Menghapus %1...
ConfirmUninstall=Hapus %1 dari komputer ini? Alat coding yang tersambung dikembalikan ke pengaturan lamanya.
UninstallStatusLabel=Tunggu sebentar, %1 sedang dihapus.
UninstalledAll=%1 sudah dihapus dari komputer ini.
UninstalledMost=%1 sudah dihapus. Sebagian file tertinggal dan bisa dihapus sendiri.

[Tasks]
Name: autostart; Description: "Jalankan AmbisRouter saat login ke Windows"; Flags: unchecked
Name: desktopicon; Description: "Buat pintasan di desktop"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "ambis-router.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\AmbisRouter"; Filename: "{app}\ambis-router.exe"
Name: "{autodesktop}\AmbisRouter"; Filename: "{app}\ambis-router.exe"; Tasks: desktopicon

[Registry]
; Isinya harus sama dengan `command()` di src/desktop.rs.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AmbisRouter"; ValueData: """{app}\ambis-router.exe"" --no-browser"; Tasks: autostart

[Run]
Filename: "{app}\ambis-router.exe"; Description: "Jalankan AmbisRouter"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\ambis-router.exe"; Parameters: "uninstall"; Flags: waituntilterminated; RunOnceId: "Lepaskan"

[UninstallDelete]
Type: files; Name: "{app}\ambis-router.lama.exe"
Type: files; Name: "{app}\ambis-router.baru.exe"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Exe: String;
begin
  Result := '';
  Exe := ExpandConstant('{app}\ambis-router.exe');
  if FileExists(Exe) then
    if not Exec(Exe, 'quit', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      Result := 'AmbisRouter masih berjalan. Klik kanan ikonnya di dekat jam, pilih Keluar, lalu coba lagi.';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Data: String;
begin
  Data := ExpandConstant('{userappdata}\AmbisRouter');
  if (Step = usPostUninstall) and DirExists(Data) and not UninstallSilent then
    if MsgBox('Hapus juga data AmbisRouter: akun provider, API key, dan riwayat pemakaian?' + #13#10#13#10 +
      'Pilih No kalau suatu saat ingin memasangnya lagi.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(Data, True, True, True);
end;
