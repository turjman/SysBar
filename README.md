# SysBar

[![CI](https://github.com/turjman/SysBar/actions/workflows/ci.yml/badge.svg)](https://github.com/turjman/SysBar/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/turjman/SysBar)](https://github.com/turjman/SysBar/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

**Your PC's vital signs on the taskbar.** Network speed, CPU / GPU / SSD temperatures and today's
data use, always in view, in one 276 KB Rust exe that never slows Explorer down.

![SysBar on the Windows 11 taskbar, beside Start and Search](docs/images/sysbar-taskbar.png)

## Why SysBar

Most taskbar monitors either inject themselves into Explorer's taskbar window or read the CPU's
sensors through an old kernel driver (WinRing0) that Microsoft Defender now flags as a vulnerable
driver. The first can freeze the whole taskbar when the monitor stalls; the second leaves a
known-exploitable driver on your PC.

SysBar does neither:

| What | Typical&nbsp;taskbar&nbsp;monitor | SysBar |
|---|---|---|
| Placement | Injected into Explorer's taskbar (`SetParent`) | Its own small window over the taskbar: Explorer never waits on it |
| CPU&nbsp;temperature&nbsp;driver | WinRing0 (flagged by Defender) | [PawnIO](https://pawnio.eu/), a signed, maintained driver, opened only by a tiny elevated helper |
| Readings | Often on the UI thread | On a worker thread: the window only draws |
| Size | Often several MB, with a runtime or DLLs beside it | One 276 KB exe, no DLLs, no runtime, no installer |
| Network&nbsp;access | Some phone home or check for updates | None: SysBar never opens a network connection |

## What it shows

![SysBar close-up](docs/images/sysbar-closeup.png)

| Reading | Where it comes from | Refreshed |
|---|---|---|
| Upload&nbsp;/&nbsp;download | All physical adapters (Wi-Fi, Ethernet), not virtual ones (VPN, Hyper-V, WSL), so nothing is counted twice | every second |
| CPU&nbsp;temperature | Package temperature from the CPU's thermal MSR, through PawnIO (optional helper) | every second |
| GPU&nbsp;temperature | NVIDIA's NVML, loaded at run time | every 2 s |
| SSD&nbsp;temperature | The Windows disk's NVMe health log | every 5 s |
| Total&nbsp;traffic | Today's download + upload, from midnight local time, kept across restarts | every second |

Hover over it for the details, right-click it for the options:

| Tooltip | Right-click menu |
|---|---|
| ![The tooltip: speeds, today's totals, adapters, CPU load, GPU model](docs/images/sysbar-tooltip.png) | ![The menu: dock left or beside the clock, text size, start with Windows, reset today's total, exit](docs/images/sysbar-menu.png) |

## Use cases

**Watching a big download or upload.** A game, an OS image, a backup to the cloud: the speed is
there without opening Task Manager, and you see the moment it stalls.

**Living with a data cap.** On a metered connection, a phone hotspot or a travel SIM, "Total
traffic" tells you how much of today's allowance is gone. It survives restarts and starts again at
midnight; "Reset today's total" starts it again by hand (when you switch SIMs, for example).

**Catching a background hog.** Upload running at 5 MB/s while you are doing nothing? Something is
syncing, updating or uploading. You notice it in seconds, not when the bill comes.

**Keeping a laptop cool under load.** Compiling, rendering, training a model or gaming: CPU and GPU
temperatures in view tell you when the machine is near its limit (the tooltip also shows the CPU
load), so you can raise the fan profile, plug in, or ease off before it throttles.

**Big file copies to an NVMe SSD.** NVMe drives slow themselves down when they get hot (often
from about 70 °C). Watching the SSD temperature explains a copy that suddenly drops in speed.

**Replacing a flagged monitor.** If Defender quarantined your old taskbar monitor because of its
WinRing0 driver, SysBar gives you the same readings with a signed driver and nothing hooked into
Explorer.

## It stays out of the way

- **Full screen**: it hides while a full-screen app (a game, a video) covers its screen, and comes
  back after.
- **Light and dark taskbar**: the text follows Windows' theme.
- **Any scaling**: per-monitor DPI aware, so the text is drawn sharp at every scaling (the pictures here are at 225 % on a 4K screen).
- **Your layout**: dock it at the left of the taskbar (after the Widgets button on a centred
  taskbar) or beside the clock, or drag it anywhere and it stays there.
- **After sleep and hibernation**: the GPU and disk readings reconnect by themselves.

Light on resources, measured on a Windows 11 laptop:

| Resource | Use |
|---|---|
| CPU | About 0.1 % of the machine, 2 threads |
| Memory | About 20 MB (the CPU helper: under 1 MB) |
| Disk | 276 KB exe + 217 KB helper; today's totals written once a minute |

## Download

Needs Windows 11 (Windows 10 should work but is not tested). Get the files from
**[the latest release](https://github.com/turjman/SysBar/releases/latest)**:

| File | For |
|---|---|
| `SysBar.exe` | Everything but the CPU temperature. Put it in a folder where it can stay (for example `%LOCALAPPDATA%\Programs\SysBar`), run it, then right-click it and tick "Start with Windows". |
| `SysBar-<version>-windows-x64.zip` | The same exe plus the CPU temperature helper. Extract it, run `SysBar.exe`, then right-click `install_cpu_sensor.ps1` and choose "Run with PowerShell" (it asks for admin once). |

The exe is not code-signed, so Windows SmartScreen may say "Windows protected your PC": choose
"More info", then "Run anyway". Each release lists the files' SHA-256 checksums.

## Build from source

Needs [Rust](https://rustup.rs/) with the MSVC toolchain.

```powershell
git clone https://github.com/turjman/SysBar.git
cd SysBar
.\install_sysbar.ps1
```

This builds a release, copies `SysBar.exe` to `%LOCALAPPDATA%\Programs\SysBar`, starts it and makes
it start with Windows (the `HKCU\...\Run` key). No admin rights needed. Run it again to update.

### Making a release

Releases are built by GitHub Actions (`.github/workflows/release.yml`). Set the new version in
`Cargo.toml`, commit and push, then push a tag with the same version:

```powershell
git tag v2.0.1
git push origin v2.0.1
```

The workflow builds on Windows, checks that the tag matches `Cargo.toml`, and publishes the release
with `SysBar.exe`, the zip and their SHA-256 checksums. Run by hand (Actions, Release, Run
workflow), it builds the same files as the run's artifacts and publishes nothing.

## CPU temperature (optional, admin once)

Reading the CPU's temperature needs a kernel driver, and PawnIO only lets administrators open it.
So a small helper, `sysbar_sensor.exe`, runs elevated and hands the reading to SysBar through a
read-only shared memory block. SysBar itself never runs as admin.

```powershell
.\install_cpu_sensor.ps1            # asks for admin once; -Uninstall removes it
```

It installs PawnIO with winget if it is missing, copies the helper to `C:\Program Files\SysBar`
(where a normal user cannot replace it) and adds a scheduled task that starts it at logon, without
a UAC prompt. Without the helper, SysBar shows everything else and the tooltip says why the CPU
temperature is missing.

## How it works

```
  +----------------------------+  a message  +--------------------------+
  | worker thread, every 1 s   |  each 1 s   | window thread            |
  |   network: GetIfTable2     | ----------> |   draws the text into a  |
  |   CPU load: GetSystemTimes |             |   layered window (GDI)   |
  |   GPU: NVML                |             |   tooltip, menu, drag    |
  |   SSD: NVMe health log     |             +--------------------------+
  |   CPU temp: shared block   |
  +-------------^--------------+
                | read only
  +-------------+--------------+  MSR reads  +--------------------------+
  | sysbar_sensor.exe          | ----------> | PawnIO driver (signed)   |
  | elevated, at logon         |             | IntelMSR module          |
  +----------------------------+             +--------------------------+
```

The window thread never waits on a sensor: a slow NVMe query or a GPU driver that is waking up
cannot freeze SysBar, and SysBar cannot freeze the taskbar, because it is not part of it.

| File | What it does |
|---|---|
| `src/main.rs` | The window: layout, drawing, placement, tooltip, menu, drag |
| `src/sensors.rs` | The worker thread and every reading |
| `src/settings.rs` | Settings in the registry, the Run key, the taskbar's theme and layout |
| `src/sensor_block.rs` | The shared block's layout, used by both programs |
| `src/bin/sysbar_sensor.rs` | The elevated CPU temperature helper |

## Troubleshooting

| You see | Why, and what to do |
|---|---|
| `CPU: 12 %` instead of a temperature | The CPU helper is not installed or not running: run `install_cpu_sensor.ps1`. The tooltip gives the reason. |
| `GPU: --` | No NVIDIA GPU or driver (only NVIDIA is read for now). |
| `GPU: sleep` | A laptop's NVIDIA card that Windows switched off because nothing uses it. SysBar does not wake it; the temperature comes back when an app uses the card. |
| `SSD: --` | The Windows disk is not an NVMe SSD (SATA drives are not read). |
| SysBar is gone | A full-screen app covers its screen: it comes back when that app leaves full screen. If the screen it was dragged to is unplugged, it docks itself at the left of the taskbar. |

## Uninstall

```powershell
.\install_cpu_sensor.ps1 -Uninstall                     # if you installed the CPU helper
Stop-Process -Name SysBar
Remove-ItemProperty HKCU:\Software\Microsoft\Windows\CurrentVersion\Run -Name SysBar
Remove-Item -Recurse "$env:LOCALAPPDATA\Programs\SysBar", HKCU:\Software\SysBar
```

PawnIO stays installed; remove it with `winget uninstall namazso.PawnIO`.

## Limits

- CPU temperature: Intel CPUs (PawnIO's IntelMSR module). AMD is not read yet.
- GPU temperature: NVIDIA only.
- SSD temperature: the NVMe disk Windows runs from.
- English text only.

## Credits

[PawnIO](https://pawnio.eu/) by namazso. `sensor/IntelMSR.bin` is PawnIO's module, distributed
under the LGPL 2.1 (`sensor/IntelMSR-LICENSE.txt`).

## License

SysBar is released under the [MIT License](LICENSE). PawnIO's `IntelMSR.bin` keeps its own
licence, the LGPL 2.1.
