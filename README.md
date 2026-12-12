# Halo OS

A friendly desktop operating system you can boot from a USB stick. Halo starts straight into a clean, colourful desktop with a dock, windows that snap, quick search and a set of everyday apps.

![Halo booting in a virtual machine](docs/screenshots/real-boot.png)
*The real ISO, booted in QEMU (UEFI). It reaches the desktop in about a minute.*

## Features

### Desktop
A clock and today's agenda on the wallpaper and a dock that magnifies on hover. Five space wallpapers come built in: the Cosmic Cliffs from the James Webb telescope, Saturn backlit by the Sun, Earth setting behind the Moon, an aurora seen from orbit, and the Milky Way above Earth.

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

### Sign-in, accounts and a lock screen
Halo starts at a sign-in screen. Accounts are real Linux users: each has a password, a home folder, and their own notes, drawings, settings and terminal. Nobody sees anyone else's files.

- **Passwords** are checked against `/etc/shadow` with `crypt(3)`, the same way `login` does. After 5 wrong passwords, sign-in waits 30 seconds, and every wrong try takes a second.
- **Lock** the screen from the Halo menu or with Ctrl Alt L, or set it to lock by itself after 5, 15 or 30 idle minutes.
- **Settings › Accounts** lets you change your password. Administrators (members of the `sudo` group, who can also use `sudo` in the terminal) can add and remove accounts and choose who is an administrator.
- On a live USB, `/etc` resets at every boot, so accounts are also saved on the `HALODATA` drive and come back at the next boot.

The built-in `halo` account starts with no password. Give it one in Settings.

![Sign-in screen](docs/screenshots/sign-in.png)
![Settings: accounts](docs/screenshots/accounts.png)

### Install Halo on a computer
The **Install Halo** app copies the running system from the USB drive onto an internal drive, so the computer starts Halo by itself and keeps everything. It lists the drives with what is on them now, never offers the USB drive Halo is running from, and only erases a drive after you type its name. It makes a GPT disk with a 512 MB EFI partition and an ext4 root, copies the system with a progress bar, brings your accounts and files along, and installs the systemd-boot loader. Installing needs an administrator and a UEFI computer.

![Choosing a drive](docs/screenshots/install-drive.png)
![Confirming the erase](docs/screenshots/install-confirm.png)

### A real terminal and Task Manager
On the bootable Halo, Terminal is a real `bash` shell running as the `halo` user in a pseudo-terminal, drawn with [xterm.js](https://xtermjs.org). Colours, `top`, `nano`, Ctrl+C and resizing all work. Ctrl+Shift+C and Ctrl+Shift+V copy and paste.

Task Manager lists every running process from `/proc`, with its CPU and memory use, and can end your own programs. It refuses to end system processes. In the web version, Terminal is a simple built-in shell and Task Manager lists Halo's windows.

![Terminal and Task Manager](docs/screenshots/terminal-taskmgr.png)
*Captured with `halod` serving the desktop, as on the booted OS.*

### OS Lab: operating-system algorithms you can watch
An app with five interactive simulators for the core topics of an operating-systems course. Edit the inputs and see the result immediately:

- **CPU scheduling:** FCFS, SJF, SRTF, Round Robin and Priority (with and without preemption). Shows a Gantt chart, completion, turnaround, waiting and response times, and a comparison of every algorithm.
- **Page replacement:** FIFO, LRU and Optimal. Shows the frames after every reference, hits and faults, and faults for 1 to 7 frames, with Belady's anomaly highlighted.
- **Deadlock:** the Banker's algorithm. Checks whether the state is safe, explains each step of the safe sequence, and grants or refuses resource requests.
- **Disk scheduling:** FCFS, SSTF, SCAN, C-SCAN, LOOK and C-LOOK, with the head's path drawn and total head movement compared.
- **Producer–consumer:** two producers and two consumers share a buffer guarded by the `empty`, `full` and `mutex` semaphores. Threads visibly sleep and wake.

The results are checked against the worked examples in Silberschatz, *Operating System Concepts* (for example FIFO 15, LRU 12 and Optimal 9 page faults for the classic reference string, and SRTF average waiting time 6.5). The algorithms are plain functions you can call from the browser console as `OSLAB.sched(...)`, `OSLAB.pages(...)`, `OSLAB.banker(...)`, `OSLAB.request(...)` and `OSLAB.disk(...)`.

![CPU scheduling](docs/screenshots/lab-cpu.png)
![Page replacement](docs/screenshots/lab-pages.png)
![Deadlock: Banker's algorithm](docs/screenshots/lab-deadlock.png)
![Disk scheduling](docs/screenshots/lab-disk.png)
![Producer–consumer](docs/screenshots/lab-sync.png)

### Halo Mini Kernel: an OS kernel written from scratch
The boot menu has a second entry, **Halo Mini Kernel (written from scratch)**. It starts a small 32-bit x86 kernel in [`kernel/`](kernel) (about 1,000 lines of C and assembly) instead of Linux, to show what an operating system does underneath. It uses no code from Linux or any other OS:

- **Boot:** GRUB loads it with Multiboot2, from BIOS or UEFI. It asks GRUB for a 1024×768 framebuffer and draws its own text with an 8×16 font, or uses VGA text mode when there is no framebuffer.
- **CPU set-up:** its own GDT (flat segments), IDT, interrupt stubs and handlers for all 32 CPU exceptions.
- **Devices:** the 8259 interrupt controller, the 8253 timer at 100 Hz, a PS/2 keyboard driver and the CMOS clock.
- **Memory:** a bitmap of 4 KB frames built from the boot loader's memory map, paging with page 0 left unmapped so null pointers fault, and a first-fit heap that merges free blocks.
- **Tasks:** kernel threads with their own stacks and a preemptive round-robin scheduler (10 ms time slice), with sleep, kill and per-task CPU use.
- **Shell:** `help`, `ps`, `mem`, `demo` (three tasks drawing progress bars at different speeds), `primes` (a task that never sleeps, so you can see the timer take the CPU back), `kill`, `cpu`, `date`, in-memory files (`ls`, `cat`, `write`, `rm`), and `crash` / `divzero`, which show the panic screen. `reboot` goes back to the boot menu.

![Halo Mini Kernel running four tasks](docs/screenshots/mini-kernel.png)
![Halo Mini Kernel catching a null pointer](docs/screenshots/mini-kernel-panic.png)

It is in the boot menu of the USB drive and, after **Install Halo**, of the installed system too. That menu shows for 2 seconds before Halo OS starts. Installed systems boot with systemd-boot, which cannot load this kind of kernel, so the ISO also carries `halo-mini.efi`: a small GRUB program with the kernel inside it, which systemd-boot can start (`make -C kernel halo-mini.efi`).

To build and try it on its own: `make -C kernel iso`, then `qemu-system-x86_64 -cdrom kernel/halo-mini.iso`. It is aimed at virtual machines and PCs that still emulate the PS/2 keyboard and legacy timer; it has no disk, USB or network drivers. The font is Terminus (SIL Open Font License).

### Apps
Notes, Files, Terminal, Task Manager, OS Lab, Calculator, Paint, Calendar, Tasks, Clock, Music, Monitor, Weather, Camera, Photos, Recorder, Converter, Snake, Memory and Settings.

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
| Halo Mini Kernel | C, x86 assembly | [`kernel/`](kernel): the from-scratch kernel in the second boot menu entry |
| Kernel, display (cage or X11) | C | Debian 12 Linux kernel; a Wayland kiosk on real GPUs, plain X11 on basic graphics |
| `halod` | Rust | System service on `127.0.0.1:7777`: sign-in and accounts, Wi-Fi, volume, brightness, battery, files, saved data, power, shells in pseudo-terminals, the process list |
| Desktop and apps | HTML / JS | [`index.html`](index.html), shown full screen in Chromium |
| Build and test scripts | Bash, Python | [`build-iso.sh`](build-iso.sh), [`test-vm.sh`](test-vm.sh), [`screenshots.py`](screenshots.py) |

`halod` only answers requests from the desktop itself (local host, same-origin, a custom header on every change). Until someone signs in, and while the screen is locked, it refuses everything except sign-in, status and power. It only reads inside the signed-in user's home folder and `/media`, and only writes inside their home folder. Shells it starts drop root and run as that user, and it only ends processes that belong to them.

`vendor/xterm` holds xterm.js 5.5.0 and its fit addon (MIT licence, see `vendor/xterm/LICENSE`), so the terminal works offline.

## Try it

**In a browser:** open [`index.html`](index.html). Everything works except the hardware controls, and there is one Guest account without a password.

**On a PC:**
1. Build the ISO on Linux or WSL as root: `bash build-iso.sh <output-folder> <Timezone>`, for example `bash build-iso.sh /mnt/d/halo-os Asia/Kolkata`. The first build takes about 40 minutes.
2. Write `halo-os.iso` to a USB stick with Rufus (DD image mode) or copy it to a Ventoy stick.
3. Boot from the stick. If the screen stays black, pick **Halo OS (safe graphics)** in the boot menu.

**Keeping your data:** Halo runs from the stick, so changes are lost at shutdown. To keep them, add a partition formatted as ext4 and labelled `HALODATA`. Halo finds it and saves accounts, notes and settings there.

## Wallpaper credits

The photos in [`wallpapers/`](wallpapers) come from [NASA's image library](https://images.nasa.gov), cropped and resized to 2560×1600.

| Wallpaper | Credit | NASA ID |
|---|---|---|
| Cosmic Cliffs | NASA, ESA, CSA, STScI (James Webb Space Telescope) | `carina_nebula` |
| Saturn | NASA/JPL-Caltech/Space Science Institute (Cassini) | `PIA17172` |
| Earthset | NASA (Artemis II) | `art002e021278` |
| Aurora | NASA (International Space Station) | `iss043e059141` |
| Milky Way | NASA (International Space Station) | `iss063e058447` |

## Updating the pictures

```sh
pip install playwright && python -m playwright install chromium
python screenshots.py              # desktop features, from index.html
bash test-vm.sh <out> uefi 90      # real boot capture (copy shot-uefi-90.png to docs/screenshots/real-boot.png)
# terminal-taskmgr.png needs halod running (real shell and processes), so it is captured separately
```
