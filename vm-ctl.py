#!/usr/bin/env python3
"""Drive the test VM through QEMU's monitor socket.
  vm-ctl.py shot <file.png>        save a screenshot
  vm-ctl.py key <combo>            press keys, e.g. ctrl-alt-f2
  vm-ctl.py type "<text>"          type text (\\n = Enter)
"""
import socket, sys, time
SOCK = "/tmp/halo-qm.sock"
KEYS = {' ': 'spc', '\n': 'ret', '-': 'minus', '=': 'equal', '/': 'slash', '.': 'dot', ',': 'comma', ';': 'semicolon',
        "'": 'apostrophe', '\\': 'backslash', '[': 'bracket_left', ']': 'bracket_right', '`': 'grave_accent', '*': 'asterisk',
        '|': 'shift-backslash', '>': 'shift-dot', '<': 'shift-comma', '_': 'shift-minus', ':': 'shift-semicolon', '"': 'shift-apostrophe',
        '&': 'shift-7', '~': 'shift-grave_accent', '$': 'shift-4', '(': 'shift-9', ')': 'shift-0', '!': 'shift-1', '+': 'shift-equal',
        '{': 'shift-bracket_left', '}': 'shift-bracket_right', '?': 'shift-slash', '@': 'shift-2', '#': 'shift-3', '%': 'shift-5', '^': 'shift-6'}
def mon(cmds):
    s = socket.socket(socket.AF_UNIX); s.connect(SOCK); time.sleep(.2); s.recv(65536)
    for c in cmds:
        s.send((c + "\n").encode()); time.sleep(.12)
    time.sleep(.5); s.close()
def key(ch):
    if ch.isupper(): return 'shift-' + ch.lower()
    return KEYS.get(ch, ch)
op, arg = sys.argv[1], sys.argv[2]
if op == 'shot': mon([f"screendump {arg} -f png"]); time.sleep(1)
elif op == 'key': mon([f"sendkey {arg}"])
elif op == 'type': mon([f"sendkey {key(c)}" for c in arg.replace('\\n', '\n')])
