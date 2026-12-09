#!/usr/bin/env python3
"""Boot halo-os.iso in QEMU with a serial console, add console=ttyS0 at the GRUB menu,
log in as halo over serial and run diagnostic commands.  Usage: vm-debug.py <out-dir> "<cmd>" ["<cmd>" ...]"""
import os, socket, subprocess, sys, time
OUT, ISO, CMDS = sys.argv[1], sys.argv[2], sys.argv[3:]
MON, SER = "/tmp/halo-qm.sock", "/tmp/halo-ser.sock"
for p in (MON, SER):
    if os.path.exists(p): os.remove(p)
subprocess.run("pkill -f qemu-system-x86_64", shell=True)
time.sleep(1)
subprocess.run(["qemu-system-x86_64", "-enable-kvm", "-cpu", "host", "-m", "3072", "-smp", "2", "-cdrom", ISO,
                "-boot", "d", "-vga", os.environ.get("VGA", "std"), "-display", "none", "-monitor", f"unix:{MON},server,nowait",
                "-serial", f"unix:{SER},server,nowait", "-daemonize"], check=True)
def mon(*cmds):
    s = socket.socket(socket.AF_UNIX); s.connect(MON); time.sleep(.1); s.recv(65536)
    for c in cmds: s.send((c + "\n").encode()); time.sleep(.12)
    s.close()
KEYS = {' ': 'spc', '=': 'equal', '.': 'dot', '_': 'shift-minus', '/': 'slash', '-': 'minus'}
ser = socket.socket(socket.AF_UNIX); ser.connect(SER); ser.settimeout(1)
buf = b""
def read_until(token, limit, start=0):
    global buf
    end = time.time() + limit
    while time.time() < end:
        try:
            d = ser.recv(65536)
            if d: buf += d
        except socket.timeout: pass
        if token.encode() in buf[start:]: return True
    return False
ok = read_until("login:", 150)
ser.send(b"\r"); time.sleep(1); ser.send(b"halo\r"); read_until("$ ", 20)
for c in CMDS:
    mark = len(buf)
    ser.send((c + "\r").encode()); time.sleep(1)
    read_until("halo@halo:~$ ", 120, mark + len(c))  # wait for this command's own prompt
open(f"{OUT}/serial.log", "wb").write(buf)
print("login prompt seen:", ok)
print(buf.decode("utf-8", "replace")[-6000:])
