import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import os from "node:os";
import path from "node:path";

const nativeRoot = new URL("../src-tauri/", import.meta.url);
const read = (file) => fs.readFileSync(new URL(file, nativeRoot), "utf8").replace(/\r\n/g, "\n");
const config = JSON.parse(read("tauri.conf.json"));
const fullConfig = JSON.parse(read("tauri.full.conf.json"));

test("Windows packages keep the supported runtime target, languages and full installer mode", () => {
  assert.equal(config.bundle.windows.minimumWebview2Version, "109.0.0.0");
  assert.match(read("../vite.config.ts"), /target:\s*"edge109"/);
  assert.deepEqual(config.bundle.targets, ["nsis"]);
  assert.deepEqual(config.bundle.windows.nsis.languages, ["SimpChinese", "TradChinese", "English"]);
  assert.equal(fullConfig.bundle.windows.webviewInstallMode.type, "offlineInstaller");
});

test("both Windows installers capture startup before maintenance and apply it after copying", () => {
  const template = read("installer/installer.nsi");
  assert.equal(config.bundle.windows.nsis.installMode, "currentUser");
  assert.match(template, /Function \.onInit[^]*?!insertmacro SetContext\s+!insertmacro DISCOAS_CAPTURE_AUTOSTART[^]*?FunctionEnd/);
  assert.match(template, /Section Install\b[^]*?WriteUninstaller[^]*?!insertmacro DISCOAS_APPLY_AUTOSTART[^]*?SectionEnd/);
  assert.ok(template.includes(String.raw`!define DISCOAS_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"`));
});

const compiler = path.join(process.env.LOCALAPPDATA ?? "", "tauri", "NSIS", "makensis.exe");
test("NSIS startup on fresh install, update, and reinstall with a changed path", {
  skip: process.platform !== "win32" || !fs.existsSync(compiler),
}, () => {
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "discoas-installer-"));
  const options = { cwd, windowsHide: true, timeout: 30000 };
  try {
    // Only the temporary HKCU subtree is used. No real installation or startup entry.
    const key = "Software\\DiscoAS-Test-" + randomUUID();
    const script = String.raw`
Unicode true
RequestExecutionLevel user
SilentInstall silent
OutFile "startup-test.exe"
!include "LogicLib.nsh"
!include "hooks.nsh"
!define PRODUCTNAME "DiscoAS"
!define MAINBINARYNAME "discoas"
!define DISCOAS_RUN_KEY "${key}\Startup"
!define UNINSTKEY "${key}\Install"
Var UpdateMode
Var WixMode
Var DiscoASStartAtLogin

Section
  SetShellVarContext current
  SetRegView 64
  StrCpy $INSTDIR "C:\My Apps\DiscoAS"
  !insertmacro DISCOAS_CAPTURE_AUTOSTART
  !insertmacro DISCOAS_APPLY_AUTOSTART
  ReadRegStr $3 HKCU "${key}\Startup" "DiscoAS"
  StrCmp $3 '"C:\My Apps\DiscoAS\discoas.exe" --background' +2
    Goto failed

  ; Uninstalling the former version during an upgrade clears its startup entry.
  WriteRegStr HKCU "${key}\Install" "UninstallString" "old.exe"
  !insertmacro DISCOAS_CAPTURE_AUTOSTART
  DeleteRegKey HKCU "${key}\Install"
  DeleteRegValue HKCU "${key}\Startup" "DiscoAS"
  StrCpy $INSTDIR "D:\New Location"
  !insertmacro DISCOAS_APPLY_AUTOSTART
  ReadRegStr $3 HKCU "${key}\Startup" "DiscoAS"
  StrCmp $3 '"D:\New Location\discoas.exe" --background' +2
    Goto failed

  ; The user turned startup off. Reinstalling the same version must preserve it.
  WriteRegStr HKCU "${key}\Install" "DisplayVersion" "2.2.1"
  DeleteRegValue HKCU "${key}\Startup" "DiscoAS"
  !insertmacro DISCOAS_CAPTURE_AUTOSTART
  DeleteRegKey HKCU "${key}\Install"
  !insertmacro DISCOAS_APPLY_AUTOSTART
  ReadRegStr $3 HKCU "${key}\Startup" "DiscoAS"
  StrCmp $3 "" +2
    Goto failed

  ; Explicit update with a missing uninstall record.
  StrCpy $UpdateMode 1
  !insertmacro DISCOAS_CAPTURE_AUTOSTART
  !insertmacro DISCOAS_APPLY_AUTOSTART
  ReadRegStr $3 HKCU "${key}\Startup" "DiscoAS"
  StrCmp $3 "" done
  failed:
    SetErrorLevel 1
  done:
    DeleteRegKey HKCU "${key}"
SectionEnd
`;
    fs.writeFileSync(path.join(cwd, "hooks.nsh"), read("installer/hooks.nsh"));
    fs.writeFileSync(path.join(cwd, "test.nsi"), script);
    execFileSync(compiler, ["/V2", "/INPUTCHARSET", "UTF8", "test.nsi"], options);
    execFileSync(path.join(cwd, "startup-test.exe"), [], options);
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true, maxRetries: 3 });
  }
});
