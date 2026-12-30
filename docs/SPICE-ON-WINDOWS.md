# A SPICE server on a Windows computer

How to have a virtual machine on a Windows computer that rustytsc can show over SPICE, to
try rustytsc against one. **Nobody here has run the steps on a Windows computer yet** (written 2026-12-29 from
the pages of [MSYS2](https://packages.msys2.org/packages/mingw-w64-ucrt-x86_64-qemu),
[QEMU](https://www.qemu.org/docs/master/system/whpx.html) and
[spice-space.org](https://www.spice-space.org/download.html)): correct them as they are tried. What is
said below of Windows in the machine was seen with Windows 11 in QEMU on Linux.

SPICE shows a virtual machine's screen, not the Windows computer's own. For that one, use
Remote Desktop or a VNC server.

## On the Windows computer

Windows 10 (2004 or later) or 11, 64-bit.

1. **Hypervisor Platform**, in PowerShell as administrator; then restart:

   ```powershell
   DISM /online /Enable-Feature /FeatureName:HypervisorPlatform /All
   ```

2. **QEMU with SPICE:** install [MSYS2](https://www.msys2.org/), and in its UCRT64 window:

   ```bash
   pacman -S mingw-w64-ucrt-x86_64-qemu
   ```

3. **A disk and a password** (60 characters at most), in PowerShell:

   ```powershell
   mkdir C:\vm; & C:\msys64\ucrt64\bin\qemu-img.exe create -f qcow2 C:\vm\win.qcow2 64G
   Set-Content C:\vm\spice.txt -NoNewline -Encoding ascii -Value (Read-Host "SPICE password")
   ```

4. **The firewall**, for the local network only (PowerShell as administrator):

   ```powershell
   New-NetFirewallRule -DisplayName "QEMU SPICE" -Direction Inbound -Protocol TCP -LocalPort 5930 -RemoteAddress LocalSubnet -Action Allow
   ```

5. **Start the machine**, with a Windows 10 installation image at `C:\vm\windows.iso`
   (Windows 11 wants a TPM, which this has not):

   ```powershell
   & C:\msys64\ucrt64\bin\qemu-system-x86_64.exe -accel whpx -M pc -smp cores=4 -m 6G `
     -drive file=C:\vm\win.qcow2,if=ide -cdrom C:\vm\windows.iso -nic user,model=e1000 `
     -device qxl-vga -device ich9-usb-ehci1 -device usb-tablet `
     -object secret,id=pw,file=C:\vm\spice.txt -spice port=5930,password-secret=pw `
     -device virtio-serial -chardev spicevmc,id=agent,name=vdagent `
     -device virtserialport,chardev=agent,name=com.redhat.spice.0 `
     -audiodev spice,id=snd -device intel-hda -device hda-duplex,audiodev=snd -display none
   ```

   One display and a tablet, until the guest tools are in: with a second card and no agent
   the mouse goes by how far it moves, tablet or not, and may not work at all.

   For **folders** and **USB devices**, add:

   ```powershell
     -chardev spiceport,id=dav,name=org.spice-space.webdav.0 `
     -device virtserialport,chardev=dav,name=org.spice-space.webdav.0 `
     -chardev spicevmc,id=usb1,name=usbredir -device usb-redir,chardev=usb1
   ```

## In the machine

- [SPICE guest tools](https://www.spice-space.org/download/windows/spice-guest-tools/spice-guest-tools-latest.exe):
  the screen's driver, and the agent for its size, the clipboard and pasted files. Restart.
  If the clipboard doesn't work, also the
  [virtio-win guest tools](https://fedorapeople.org/groups/virt/virtio-win/direct-downloads/latest-virtio/virtio-win-guest-tools.exe)
  ([why](https://gitlab.freedesktop.org/spice/win32/spice-nsis/-/issues/19)).
- **If the desktop doesn't take the window's size,** look in Device Manager for the VirtIO
  serial driver: the agent speaks through it. Windows 11 refused an older one ("can't verify
  the digital signature"); the latest virtio-win drivers, linked above, load.
- **A second display:** with the guest tools in, shut the machine down and start it with
  `-device qxl` added after `-device qxl-vga`. If both stay black, restart it once.
- For folders, the [Spice WebDAV daemon](https://www.spice-space.org/download/windows/spice-webdavd/),
  which isn't among the guest tools.

Files copied here go into the machine with Ctrl+V. Files copied in the machine don't come
out that way: use a shared folder.

## From here

`ipconfig` on the Windows computer gives its address; the computer to connect to is
`spice://ADDRESS:5930`. This port has no encryption: only on a network you trust.
