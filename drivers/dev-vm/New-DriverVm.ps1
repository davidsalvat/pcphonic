<#
.SYNOPSIS
    Creates the Hyper-V VM for PCphonic's own-driver work (own-driver plan, stage 2, Task 2.1).

.DESCRIPTION
    Generation 2, 4 processors, 8 GB of fixed memory, a 100 GB dynamic disk, a virtual TPM and
    Secure Boot (Windows 11 setup needs both), the "Default Switch" network and the Windows 11 ISO
    in its DVD drive, first in the boot order. Nothing on the host changes beyond the VM's files.

    Test signing is NOT enabled here: it is turned on inside the VM, after Windows is installed,
    with Secure Boot off for that VM only (see README.md in this folder). The development PC is never
    put in test-signing mode.

    Needs administrator rights (Hyper-V). Run it from an elevated PowerShell, or let it ask for
    elevation itself.

.EXAMPLE
    .\New-DriverVm.ps1 -IsoPath "$env:USERPROFILE\Downloads\Windows11_Client_x64_es-es_26300_9457.iso"
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string] $IsoPath,
    [string] $Name = 'PCphonic-driver-dev',
    [string] $Folder = 'C:\Hyper-V',
    [int] $Processors = 4,
    [UInt64] $MemoryBytes = 8GB,
    [UInt64] $DiskBytes = 100GB
)
$ErrorActionPreference = 'Stop'

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).
    IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    Write-Host 'Asking for administrator rights (Hyper-V needs them)...'
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-NoExit', '-File', "`"$PSCommandPath`"",
        '-IsoPath', "`"$IsoPath`"", '-Name', "`"$Name`"", '-Folder', "`"$Folder`"")
    Start-Process powershell -Verb RunAs -ArgumentList $argList
    return
}

if (-not (Test-Path $IsoPath)) { throw "ISO not found: $IsoPath" }
if (Get-VM -Name $Name -ErrorAction SilentlyContinue) { throw "A VM named '$Name' already exists." }
$switch = 'Default Switch'
if (-not (Get-VMSwitch -Name $switch -ErrorAction SilentlyContinue)) {
    throw "Hyper-V's '$switch' network is missing; turn Hyper-V off and on again, or create an external switch."
}

$vmFolder = Join-Path $Folder $Name
$vhd = Join-Path $vmFolder "$Name.vhdx"
New-Item -ItemType Directory -Force $vmFolder | Out-Null

New-VM -Name $Name -Generation 2 -MemoryStartupBytes $MemoryBytes -Path $Folder `
    -NewVHDPath $vhd -NewVHDSizeBytes $DiskBytes -SwitchName $switch | Out-Null
Set-VMProcessor -VMName $Name -Count $Processors
Set-VMMemory -VMName $Name -DynamicMemoryEnabled $false
Set-VMFirmware -VMName $Name -EnableSecureBoot On -SecureBootTemplate 'MicrosoftWindows'
Set-VMKeyProtector -VMName $Name -NewLocalKeyProtector
Enable-VMTPM -VMName $Name
$dvd = Add-VMDvdDrive -VMName $Name -Path $IsoPath -Passthru
Set-VMFirmware -VMName $Name -FirstBootDevice $dvd
# Checkpoints are taken by hand (README.md): automatic ones would hide a crashed driver's state.
Set-VM -VMName $Name -AutomaticCheckpointsEnabled $false

Write-Host ''
Write-Host "Created '$Name' in $vmFolder."
Write-Host 'Next: open Hyper-V Manager, connect to it, Start, and press a key when it says "Press any key to boot from CD or DVD".'
