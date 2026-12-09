# Halo OS

A friendly desktop operating system you can boot from a USB stick. Halo starts straight into a clean, colourful desktop with a dock, windows that snap, quick search and a set of everyday apps.

![Halo booting in a virtual machine](docs/screenshots/real-boot.png)
*The real ISO, booted in QEMU (UEFI). It reaches the desktop in about a minute.*

## Features

### Desktop
A clock and today's agenda on the wallpaper and a dock that magnifies on hover. The wallpaper's sky changes with the time of day.

![Desktop](docs/screenshots/desktop.png)

### Windows that snap
Drag a window to the left or right edge to fill half the screen, or to the top to fill it. Windows can be minimised, maximised and resized.

![Notes and Calendar](docs/screenshots/notes-calendar.png)

### Search everything with Ctrl K
Open apps, find notes, or type a sum and get the answer.

![Launcher](docs/screenshots/launcher.png)

### Light and dark mode
Pick light, dark or follow the system, plus an accent colour and wallpaper.

![Dark mode with Music and Monitor](docs/screenshots/dark-mode.png)
![Settings](docs/screenshots/settings.png)

### Quick settings
Wi-Fi, Bluetooth, focus, dark mode, brightness and volume in one place. On the booted OS these control the real hardware through `halod`.

![Quick settings](docs/screenshots/quick-settings.png)

### Apps
Notes, Files, Terminal, Calculator, Paint, Calendar, Tasks, Clock, Music, Monitor, Weather, Camera, Photos, Recorder, Converter, Snake, Memory and Settings.

- **Weather:** current conditions and a 7-day forecast for any city (Open-Meteo, no account needed).
- **Camera and Photos:** take photos with a webcam; Photos shows them alongside your Paint drawings.
- **Recorder:** record voice notes from the microphone and play them back.
- **Converter:** length, weight, temperature, volume, speed, data and area.
- **Memory:** a match-the-pairs card game that remembers your best score.

![Weather and Converter](docs/screenshots/weather-converter.png)
![Photos and Memory](docs/screenshots/photos-memory.png)
![Recorder and Calculator](docs/screenshots/recorder-calculator.png)

![All apps](docs/screenshots/all-apps.png)
![Files and Terminal](docs/screenshots/files-terminal.png)
![Tasks and Clock](docs/screenshots/tasks-clock.png)
![Paint and Snake](docs/screenshots/paint-snake.png)

## How it's built

| Layer | Language | What it does |
|---|---|---|
| Kernel, display (cage or X11) | C | Debian 12 Linux kernel; a Wayland kiosk on real GPUs, plain X11 on basic graphics |
| `halod` | Rust | System service on `127.0.0.1:7777`: Wi-Fi, volume, brightness, battery, files, saved data, power |
| Desktop and apps | HTML / JS | [`index.html`](index.html), shown full screen in Chromium |
| Build and test scripts | Bash, Python | [`build-iso.sh`](build-iso.sh), [`test-vm.sh`](test-vm.sh), [`screenshots.py`](screenshots.py) |

`halod` only answers requests from the desktop itself (local host, same-origin, a custom header on every change), only reads inside `/home/halo` and `/media`, and only writes inside `/home/halo`.

## Try it

**In a browser:** open [`index.html`](index.html). Everything works except the hardware controls.

**On a PC:**
1. Build the ISO on Linux or WSL as root: `bash build-iso.sh <output-folder> <Timezone>`, for example `bash build-iso.sh /mnt/d/halo-os Asia/Kolkata`. The first build takes about 40 minutes.
2. Write `halo-os.iso` to a USB stick with Rufus (DD image mode) or copy it to a Ventoy stick.
3. Boot from the stick. If the screen stays black, pick **Halo OS (safe graphics)** in the boot menu.

**Keeping your data:** Halo runs from the stick, so changes are lost at shutdown. To keep them, add a partition formatted as ext4 and labelled `HALODATA`. Halo finds it and saves notes, settings and files there.

## Updating the pictures

```sh
pip install playwright && python -m playwright install chromium
python screenshots.py              # desktop features, from index.html
bash test-vm.sh <out> uefi 90      # real boot capture (copy shot-uefi-90.png to docs/screenshots/real-boot.png)
```
