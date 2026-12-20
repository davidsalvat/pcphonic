# Driver development VM

The own-driver plan (`docs/superpowers/plans/2026-12-19-own-driver-prototype.md`, stage 2) builds and tests drivers
only inside this Hyper-V VM. The development PC is never put in test-signing mode, and no user's PC ever is
(spec `docs/superpowers/specs/2026-12-19-own-driver-research.md` §12).

## Host, once

1. Windows features: Hyper-V (all), Windows Hypervisor Platform (the Android emulator needs it next to Hyper-V).
   Restart.
2. The Windows 11 x64 ISO from microsoft.com (Download Windows 11 → disk image). Check its SHA-256 against the
   table on the same page (`certutil -hashfile <iso> SHA256`).
3. From an elevated PowerShell (the default execution policy blocks local scripts, so bypass it for this one run):

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File drivers\dev-vm\New-DriverVm.ps1 -IsoPath <iso>
   ```

   It creates `PCphonic-driver-dev` (generation 2, 4 processors, 8 GB, 100 GB dynamic disk, virtual TPM, Secure
   Boot, Default Switch) and changes nothing else on the host.

## Inside the VM

1. Hyper-V Manager → select the host in the left pane → double-click the VM → Start. Click inside the VM window
   first so it gets the keyboard, then press a key at "Press any key to boot from CD or DVD" (about 5 s; if it falls
   through to "Start PXE over IPv4", use Reset and try again).
2. Install Windows 11 Pro ("I don't have a product key"; it stays unactivated, which is fine for development).
   For a local account at the Microsoft-account screen: Shift+F10, `start ms-cxh:localonly`. A blank password works
   but rules out Hyper-V's enhanced session (shared clipboard); in the basic session, Clipboard → Type clipboard text
   pastes into the VM.
3. Windows 11 turns on BitLocker device encryption by itself. Turn it off before touching Secure Boot, or the VM
   may ask for a recovery key that nobody has. In an elevated command prompt:

   ```
   manage-bde -off C:
   reg add HKLM\SYSTEM\CurrentControlSet\Control\BitLocker /v PreventDeviceEncryption /t REG_DWORD /d 1 /f
   ```

   Wait until `manage-bde -status C:` says fully decrypted. Delete any checkpoint taken before this point: restoring
   it would bring the encryption back.
4. Shut the VM down. Hyper-V Manager → VM Settings → Security → untick Enable Secure Boot (or, elevated on the host,
   `Set-VMFirmware -VMName PCphonic-driver-dev -EnableSecureBoot Off`). Test signing does not load with Secure Boot on.
5. Start the VM. Elevated, inside it: `bcdedit /set testsigning on`, then restart. The desktop shows "Test Mode".
6. Take a checkpoint named `lista-para-drivers` (Action → Checkpoint). Go back to it after any driver experiment
   that leaves the VM unstable. Automatic checkpoints are off on purpose.
7. Install VB-CABLE in the VM for comparisons (Task 2.1), and copy in the release build of `pcphonic-desktop`.

The WDK/EWDK that builds the drivers is chosen to match the VM's Windows build; record both versions in the
stage-2 report.
