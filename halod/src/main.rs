//! halod: the Halo OS system service.
//!
//! Serves the Halo desktop from /opt/halo on 127.0.0.1:7777 and gives it a small JSON API
//! for the parts a web page cannot reach: Wi-Fi (NetworkManager), sound (ALSA), screen
//! brightness and battery (sysfs), real files, saved settings, and power.
//! Standard library only, so it builds offline with the distribution's Rust compiler.
//!
//! API (all JSON; requests that change anything must send `X-Halo: 1`):
//!   GET  /api/status                       battery, ac, brightness, volume, wifi, memory, load, uptime, persistent
//!   GET  /api/wifi                         scan: [{ssid, signal, secure, active}]
//!   POST /api/wifi/connect {ssid,password}
//!   POST /api/wifi/radio   {on}
//!   POST /api/volume       {level?, muted?}
//!   POST /api/brightness   {level}
//!   GET  /api/roots                        [{name, path}]
//!   GET  /api/files?path=                  {path, parent, entries:[{name, dir, size, mtime}]}
//!   GET  /api/file?path=                   raw bytes
//!   PUT  /api/file?path=                   write bytes (inside the signed-in user's home only)
//!   GET  /api/store, PUT /api/store        the signed-in user's saved desktop (a JSON object)
//!   POST /api/power        {action: poweroff|reboot|suspend}
//!   POST /api/term/open    {cols, rows}    start a shell as the signed-in user: {id}
//!   POST /api/term/read    {id}            wait up to 20 s for output: {data (base64), alive}
//!   POST /api/term/write   {id, data}      send keystrokes (text)
//!   POST /api/term/resize  {id, cols, rows}
//!   POST /api/term/close   {id}
//!   GET  /api/procs                        {cpu, memTotal, memAvailable, procs:[{pid, ppid, name, cmd, user, state, cpu, mem, threads, kernel, mine}]}
//!   POST /api/procs/kill   {pid, force?}   end one of the signed-in user's own processes
//!   GET  /api/auth                         {user, locked, users:[{name, full, admin, hasPassword}]}
//!   POST /api/auth/login   {name,password} sign in (5 wrong passwords: wait 30 s)
//!   POST /api/auth/logout | /api/auth/lock | /api/auth/unlock {password}
//!   POST /api/accounts/add {name, full, password, admin}   (administrators only)
//!   POST /api/accounts/remove {name} | /api/accounts/update {name, full?, admin?}
//!   POST /api/accounts/password {name, old, new}
//!
//!   GET  /api/install/disks                [{name, path, size, model, tran, removable, parts, why}]
//!   GET  /api/install                      {state, step, percent, error, disk, live, efi}
//!   POST /api/install/start {disk, confirm}  erase the disk and install Halo on it (administrators only)
//!
//! Accounts are real Linux users. Until someone signs in (and while the screen is locked),
//! everything except sign-in, status and power is refused.

use std::collections::BTreeMap;
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::FromRawFd;
use std::os::raw::c_char;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

const WEB_ROOT: &str = "/opt/halo"; // HALOD_ROOT overrides it (for testing)
const DATA_DIR: &str = "/var/lib/halo";
const MAX_BODY: usize = 16 << 20;
const MAX_FILE: u64 = 64 << 20;

static PERSISTENT: AtomicBool = AtomicBool::new(false);
static STORE_LOCK: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------- JSON

#[derive(Debug, Clone)]
enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(BTreeMap<String, J>),
}

impl J {
    fn get(&self, k: &str) -> Option<&J> {
        if let J::Obj(m) = self { m.get(k) } else { None }
    }
    fn as_str(&self) -> Option<&str> {
        if let J::Str(s) = self { Some(s) } else { None }
    }
    fn as_num(&self) -> Option<f64> {
        if let J::Num(n) = self { Some(*n) } else { None }
    }
    fn as_bool(&self) -> Option<bool> {
        if let J::Bool(b) = self { Some(*b) } else { None }
    }
}

fn obj(v: Vec<(&str, J)>) -> J {
    J::Obj(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}
fn s(x: &str) -> J {
    J::Str(x.to_string())
}
fn n(x: f64) -> J {
    J::Num(x)
}

fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn dump(j: &J) -> String {
    match j {
        J::Null => "null".into(),
        J::Bool(b) => b.to_string(),
        J::Num(x) if !x.is_finite() => "null".into(),
        J::Num(x) if x.fract() == 0.0 && x.abs() < 1e15 => format!("{}", *x as i64),
        J::Num(x) => x.to_string(),
        J::Str(t) => quote(t),
        J::Arr(a) => format!("[{}]", a.iter().map(dump).collect::<Vec<_>>().join(",")),
        J::Obj(m) => format!(
            "{{{}}}",
            m.iter().map(|(k, v)| format!("{}:{}", quote(k), dump(v))).collect::<Vec<_>>().join(",")
        ),
    }
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }
    fn lit(&mut self, word: &[u8], v: J) -> Option<J> {
        if self.b[self.i..].starts_with(word) {
            self.i += word.len();
            Some(v)
        } else {
            None
        }
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = std::str::from_utf8(self.b.get(self.i..self.i + 4)?).ok()?;
        self.i += 4;
        u32::from_str_radix(h, 16).ok()
    }
    fn string(&mut self) -> Option<String> {
        self.i += 1; // opening quote
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            match c {
                b'"' => {
                    self.i += 1;
                    return Some(out);
                }
                b'\\' => {
                    let e = *self.b.get(self.i + 1)?;
                    self.i += 2;
                    match e {
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let mut cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) && self.b.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let lo = self.hex4()?;
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo.wrapping_sub(0xDC00) & 0x3FF);
                            }
                            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    let start = self.i;
                    while self.i < self.b.len() && self.b[self.i] != b'"' && self.b[self.i] != b'\\' {
                        self.i += 1;
                    }
                    out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
                }
            }
        }
    }
    fn value(&mut self, depth: u32) -> Option<J> {
        if depth > 64 {
            return None;
        }
        self.ws();
        match self.peek()? {
            b'{' => {
                self.i += 1;
                let mut m = BTreeMap::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.i += 1;
                    return Some(J::Obj(m));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return None;
                    }
                    let k = self.string()?;
                    self.ws();
                    if self.peek() != Some(b':') {
                        return None;
                    }
                    self.i += 1;
                    let v = self.value(depth + 1)?;
                    m.insert(k, v);
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            return Some(J::Obj(m));
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut a = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.i += 1;
                    return Some(J::Arr(a));
                }
                loop {
                    a.push(self.value(depth + 1)?);
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Some(J::Arr(a));
                        }
                        _ => return None,
                    }
                }
            }
            b'"' => self.string().map(J::Str),
            b't' => self.lit(b"true", J::Bool(true)),
            b'f' => self.lit(b"false", J::Bool(false)),
            b'n' => self.lit(b"null", J::Null),
            _ => {
                let st = self.i;
                while self.i < self.b.len() && b"+-0123456789.eE".contains(&self.b[self.i]) {
                    self.i += 1;
                }
                std::str::from_utf8(&self.b[st..self.i]).ok()?.parse().ok().map(J::Num)
            }
        }
    }
}

fn parse(b: &[u8]) -> Option<J> {
    let mut p = Parser { b, i: 0 };
    let v = p.value(0)?;
    p.ws();
    if p.i == b.len() { Some(v) } else { None }
}

// ---------------------------------------------------------------- HTTP

struct Req {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Req {
    fn q(&self, k: &str) -> &str {
        self.query.get(k).map(|v| v.as_str()).unwrap_or("")
    }
    fn header(&self, k: &str) -> Option<&str> {
        self.headers.get(k).map(|v| v.as_str())
    }
    fn json(&self) -> J {
        parse(&self.body).unwrap_or(J::Null)
    }
}

fn pct_decode(t: &str) -> String {
    let b = t.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn read_req(st: &TcpStream) -> Option<Req> {
    st.set_read_timeout(Some(Duration::from_secs(15))).ok();
    let mut r = BufReader::new(st.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut it = line.split_whitespace();
    let method = it.next()?.to_string();
    let target = it.next()?.to_string();
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
        if headers.len() > 100 {
            return None;
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    if len > MAX_BODY {
        return None;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    let (p, q) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let mut query = BTreeMap::new();
    for kv in q.split('&').filter(|x| !x.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        query.insert(pct_decode(k), pct_decode(v));
    }
    Some(Req { method, path: pct_decode(p), query, headers, body })
}

fn send(st: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) {
    let reason = match code {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        413 => "Payload Too Large",
        502 => "Bad Gateway",
        _ => "Internal Server Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        code, reason, ctype, body.len()
    );
    let _ = st.write_all(head.as_bytes());
    let _ = st.write_all(body);
}

fn send_json(st: &mut TcpStream, code: u16, j: &J) {
    send(st, code, "application/json", dump(j).as_bytes());
}

fn fail(st: &mut TcpStream, code: u16, msg: &str) {
    send_json(st, code, &obj(vec![("error", s(msg))]));
}

fn ok(st: &mut TcpStream) {
    send_json(st, 200, &obj(vec![("ok", J::Bool(true))]));
}

fn mime(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("txt") | Some("md") | Some("log") | Some("csv") | Some("py") | Some("rs") | Some("sh") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

// ---------------------------------------------------------------- system helpers

fn run(cmd: &str, args: &[&str]) -> Result<String, String> {
    match Command::new(cmd).args(args).output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(if e.is_empty() { format!("{} failed", cmd) } else { e })
        }
        Err(_) => Err(format!("{} is not installed", cmd)),
    }
}

/// Run a command with `input` on its standard input (so secrets never appear in the process list).
fn run_in(cmd: &str, args: &[&str], input: &str) -> Result<(), String> {
    let mut c = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|_| format!("{} is not installed", cmd))?;
    if let Some(mut i) = c.stdin.take() {
        let _ = i.write_all(input.as_bytes());
    }
    let o = c.wait_with_output().map_err(|e| e.to_string())?;
    if o.status.success() {
        return Ok(());
    }
    let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
    Err(if e.is_empty() { format!("{} failed", cmd) } else { e })
}

fn read(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|t| t.trim().to_string())
}

fn backlight() -> Option<(PathBuf, f64, f64)> {
    let d = fs::read_dir("/sys/class/backlight").ok()?.flatten().next()?.path();
    let cur: f64 = read(&d.join("brightness"))?.parse().ok()?;
    let max: f64 = read(&d.join("max_brightness"))?.parse().ok()?;
    if max <= 0.0 { None } else { Some((d, cur, max)) }
}

/// (level 0-100, muted) of the ALSA Master control.
fn volume() -> Option<(f64, bool)> {
    let o = run("amixer", &["-M", "get", "Master"]).ok()?;
    let mut level = None;
    let mut muted = false;
    for part in o.split('[').skip(1) {
        let v = part.split(']').next().unwrap_or("");
        if let Some(p) = v.strip_suffix('%') {
            if level.is_none() {
                level = p.parse().ok();
            }
        } else if v == "off" {
            muted = true;
        }
    }
    level.map(|l| (l, muted))
}

/// Splits one line of `nmcli -t` output, honouring its `\:` escapes.
fn nm_fields(line: &str) -> Vec<String> {
    let mut v = vec![String::new()];
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                if let Some(x) = it.next() {
                    v.last_mut().unwrap().push(x);
                }
            }
            ':' => v.push(String::new()),
            c => v.last_mut().unwrap().push(c),
        }
    }
    v
}

fn wifi_state() -> J {
    let enabled = match run("nmcli", &["-t", "-f", "WIFI", "radio"]) {
        Ok(o) => o.trim() == "enabled",
        Err(_) => return J::Null,
    };
    let device = run("nmcli", &["-t", "-f", "TYPE", "device"]).map(|o| o.lines().any(|l| l == "wifi")).unwrap_or(false);
    let online = run("nmcli", &["-t", "-f", "STATE", "general"]).map(|o| o.trim().starts_with("connected")).unwrap_or(false);
    let (mut ssid, mut signal) = (J::Null, J::Null);
    if let Ok(o) = run("nmcli", &["-t", "-f", "ACTIVE,SSID,SIGNAL", "device", "wifi"]) {
        for l in o.lines() {
            let f = nm_fields(l);
            if f.len() >= 3 && f[0] == "yes" {
                ssid = s(&f[1]);
                signal = n(f[2].parse().unwrap_or(0.0));
                break;
            }
        }
    }
    obj(vec![("enabled", J::Bool(enabled)), ("device", J::Bool(device)), ("online", J::Bool(online)), ("ssid", ssid), ("signal", signal)])
}

fn wifi_scan() -> Result<J, String> {
    let o = run("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "--rescan", "yes"])?;
    let mut best: BTreeMap<String, (f64, bool, bool)> = BTreeMap::new();
    for l in o.lines() {
        let f = nm_fields(l);
        if f.len() < 4 || f[1].is_empty() {
            continue;
        }
        let sig: f64 = f[2].parse().unwrap_or(0.0);
        let secure = !f[3].is_empty() && f[3] != "--";
        let e = best.entry(f[1].clone()).or_insert((sig, secure, false));
        if sig > e.0 {
            e.0 = sig;
        }
        e.1 |= secure;
        e.2 |= f[0] == "*";
    }
    let mut v: Vec<_> = best.into_iter().collect();
    v.sort_by(|a, b| (b.1).0.partial_cmp(&(a.1).0).unwrap_or(std::cmp::Ordering::Equal));
    Ok(J::Arr(
        v.into_iter()
            .map(|(ssid, (sig, sec, act))| obj(vec![("ssid", s(&ssid)), ("signal", n(sig)), ("secure", J::Bool(sec)), ("active", J::Bool(act))]))
            .collect(),
    ))
}

fn status() -> J {
    let mut battery = J::Null;
    let mut ac = J::Null;
    if let Ok(dir) = fs::read_dir("/sys/class/power_supply") {
        for e in dir.flatten() {
            let p = e.path();
            match read(&p.join("type")).as_deref() {
                Some("Battery") if matches!(battery, J::Null) => {
                    if let Some(cap) = read(&p.join("capacity")).and_then(|c| c.parse::<f64>().ok()) {
                        battery = obj(vec![("level", n(cap)), ("state", s(&read(&p.join("status")).unwrap_or_default()))]);
                    }
                }
                Some("Mains") => ac = J::Bool(read(&p.join("online")).as_deref() == Some("1")),
                _ => {}
            }
        }
    }
    let brightness = backlight().map(|(_, c, m)| n((c / m * 100.0).round())).unwrap_or(J::Null);
    let (vol, muted) = match volume() {
        Some((l, m)) => (n(l), J::Bool(m)),
        None => (J::Null, J::Null),
    };
    let mut mem = BTreeMap::new();
    if let Ok(t) = fs::read_to_string("/proc/meminfo") {
        for l in t.lines() {
            let mut it = l.split_whitespace();
            if let (Some(k), Some(v)) = (it.next(), it.next()) {
                if k == "MemTotal:" || k == "MemAvailable:" {
                    mem.insert(k.trim_end_matches(':').to_string(), v.parse::<f64>().unwrap_or(0.0) * 1024.0);
                }
            }
        }
    }
    let load: f64 = read(Path::new("/proc/loadavg")).and_then(|t| t.split_whitespace().next().and_then(|x| x.parse().ok())).unwrap_or(0.0);
    let uptime: f64 = read(Path::new("/proc/uptime")).and_then(|t| t.split_whitespace().next().and_then(|x| x.parse().ok())).unwrap_or(0.0);
    let cpus = thread::available_parallelism().map(|c| c.get() as f64).unwrap_or(1.0);
    obj(vec![
        ("battery", battery),
        ("ac", ac),
        ("brightness", brightness),
        ("volume", vol),
        ("muted", muted),
        ("wifi", wifi_state()),
        ("memTotal", n(*mem.get("MemTotal").unwrap_or(&0.0))),
        ("memAvailable", n(*mem.get("MemAvailable").unwrap_or(&0.0))),
        ("load", n(load)),
        ("cpus", n(cpus)),
        ("uptime", n(uptime.floor())),
        ("hostname", s(&read(Path::new("/etc/hostname")).unwrap_or_else(|| "halo".into()))),
        ("persistent", J::Bool(PERSISTENT.load(Ordering::Relaxed))),
        ("live", J::Bool(is_live())),
    ])
}

// ---------------------------------------------------------------- files

/// Canonical path, only if it lies inside one of the allowed roots.
fn allowed(p: &str) -> Option<PathBuf> {
    let c = fs::canonicalize(p).ok()?;
    let h = home()?;
    if c.starts_with(&h) || c.starts_with("/media") { Some(c) } else { None }
}

/// The signed-in person's home folder.
fn home() -> Option<PathBuf> {
    desktop_user().and_then(|u| fs::canonicalize(&u.home).ok())
}

fn roots() -> J {
    let h = match home() {
        Some(h) => h,
        None => return J::Arr(vec![]),
    };
    let mut v = vec![obj(vec![("name", s("Home")), ("path", s(&h.to_string_lossy()))])];
    for base in ["/media", "/media/halo"] {
        if let Ok(dir) = fs::read_dir(base) {
            for e in dir.flatten() {
                let p = e.path();
                if p.is_dir() && p != Path::new("/media/halo") && fs::read_dir(&p).map(|mut d| d.next().is_some()).unwrap_or(false) {
                    v.push(obj(vec![("name", s(&e.file_name().to_string_lossy())), ("path", s(&p.to_string_lossy()))]));
                }
            }
        }
    }
    J::Arr(v)
}

fn list_dir(p: &str) -> Result<J, (u16, &'static str)> {
    let hs = home().ok_or((401, "Sign in first"))?.to_string_lossy().into_owned();
    let d = allowed(if p.is_empty() { &hs } else { p }).ok_or((403, "That folder is outside Home and drives"))?;
    let dir = fs::read_dir(&d).map_err(|_| (404, "Cannot open that folder"))?;
    let mut v = Vec::new();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let md = match fs::metadata(e.path()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as f64).unwrap_or(0.0);
        v.push((md.is_dir(), name, md.len() as f64, mtime));
    }
    v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    let parent = d.parent().and_then(|p| allowed(&p.to_string_lossy())).map(|p| s(&p.to_string_lossy())).unwrap_or(J::Null);
    Ok(obj(vec![
        ("path", s(&d.to_string_lossy())),
        ("parent", parent),
        (
            "entries",
            J::Arr(v.into_iter().map(|(dir, name, size, mt)| obj(vec![("name", s(&name)), ("dir", J::Bool(dir)), ("size", n(size)), ("mtime", n(mt))])).collect()),
        ),
    ]))
}

fn write_file(p: &str, body: &[u8]) -> Result<(), (u16, &'static str)> {
    let path = Path::new(p);
    let name = path.file_name().ok_or((400, "Bad file name"))?;
    let parent = fs::canonicalize(path.parent().ok_or((400, "Bad path"))?).map_err(|_| (404, "Folder not found"))?;
    let h = home().ok_or((401, "Sign in first"))?;
    if !parent.starts_with(&h) {
        return Err((403, "Files can only be saved inside Home"));
    }
    let dest = parent.join(name);
    if let Ok(c) = fs::canonicalize(&dest) {
        if !c.starts_with(&h) || c.is_dir() {
            return Err((403, "Cannot write there"));
        }
    }
    fs::write(&dest, body).map_err(|_| (500, "Could not write the file"))?;
    if let Some(u) = desktop_user() {
        let _ = Command::new("chown").arg(format!("{}:", u.name)).arg(&dest).status();
    }
    Ok(())
}

// ---------------------------------------------------------------- saved state

fn user_store(name: &str) -> PathBuf {
    Path::new(DATA_DIR).join("users").join(format!("{}.json", name))
}

/// The signed-in person's saved desktop (notes, drawings, settings).
fn load_store() -> Vec<u8> {
    let name = match desktop_user() {
        Some(u) => u.name,
        None => return b"{}".to_vec(),
    };
    fs::read(user_store(&name))
        .or_else(|e| if name == "halo" { fs::read(Path::new(DATA_DIR).join("store.json")) } else { Err(e) }) // from before accounts
        .unwrap_or_else(|_| b"{}".to_vec())
}

fn save_store(body: &[u8]) -> Result<(), (u16, &'static str)> {
    match parse(body) {
        Some(J::Obj(_)) => {}
        _ => return Err((400, "Store must be a JSON object")),
    }
    let name = desktop_user().ok_or((401, "Sign in first"))?.name;
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dest = user_store(&name);
    let _ = fs::create_dir_all(dest.parent().unwrap_or_else(|| Path::new(DATA_DIR)));
    let tmp = dest.with_extension("json.tmp");
    fs::write(&tmp, body).and_then(|_| fs::rename(&tmp, &dest)).map_err(|_| (500, "Could not save"))
}

/// A drive or partition labelled HALODATA keeps Halo's data across reboots.
fn mount_data() {
    let _ = fs::create_dir_all(DATA_DIR);
    if !is_live() {
        PERSISTENT.store(true, Ordering::Relaxed); // installed on a disk: everything is kept
        return;
    }
    for _ in 0..30 {
        if run("mountpoint", &["-q", DATA_DIR]).is_ok() {
            PERSISTENT.store(true, Ordering::Relaxed);
            return;
        }
        let dev = Path::new("/dev/disk/by-label/HALODATA");
        if dev.exists() {
            let mounted = Command::new("mount").arg(dev).arg(DATA_DIR).status().map(|s| s.success()).unwrap_or(false);
            PERSISTENT.store(mounted, Ordering::Relaxed);
            if mounted {
                eprintln!("halod: saving to the HALODATA drive");
            }
            return;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

// ---------------------------------------------------------------- users

struct User {
    uid: u32,
    gid: u32,
    name: String,
    full: String,
    home: String,
    shell: String,
}

fn passwd() -> Vec<User> {
    fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() < 7 {
                return None;
            }
            Some(User {
                uid: f[2].parse().ok()?,
                gid: f[3].parse().ok()?,
                name: f[0].into(),
                full: f[4].split(',').next().unwrap_or("").into(),
                home: f[5].into(),
                shell: f[6].into(),
            })
        })
        .collect()
}

extern "C" {
    fn posix_openpt(flags: i32) -> i32;
    fn grantpt(fd: i32) -> i32;
    fn unlockpt(fd: i32) -> i32;
    fn ptsname_r(fd: i32, buf: *mut u8, len: usize) -> i32;
    fn ioctl(fd: i32, req: u64, ...) -> i32;
    fn setsid() -> i32;
    fn setuid(uid: u32) -> i32;
    fn setgid(gid: u32) -> i32;
    fn initgroups(user: *const u8, gid: u32) -> i32;
    fn getuid() -> u32;
    fn kill(pid: i32, sig: i32) -> i32;
}

/// The person using Halo: whoever is signed in. When halod is not root (testing), whoever runs it.
fn desktop_user() -> Option<User> {
    let me = unsafe { getuid() };
    let all = passwd();
    if me != 0 {
        return all.into_iter().find(|u| u.uid == me);
    }
    let want = sess().user.clone()?;
    all.into_iter().find(|u| u.name == want)
}

// ---------------------------------------------------------------- accounts and signing in
// Accounts are real Linux users: uid 1000 and up, with a login shell. Passwords are checked
// against /etc/shadow with crypt(3), the same way `login` does. Administrators are the members
// of the `sudo` group, so they can also use sudo in the terminal.

#[link(name = "crypt")]
extern "C" {
    fn crypt(key: *const c_char, salt: *const c_char) -> *mut c_char;
}

static CRYPT_LOCK: Mutex<()> = Mutex::new(()); // crypt() returns a shared buffer
static ACCT_LOCK: Mutex<()> = Mutex::new(());
const USER_GROUPS: &[&str] = &["video", "render", "input", "audio"];
const MAX_TRIES: u32 = 5;
const LOCKOUT: u64 = 30; // seconds

struct Sess {
    user: Option<String>,
    locked: bool,
    fails: u32,
    last_fail: Option<Instant>,
}

static SESS: Mutex<Sess> = Mutex::new(Sess { user: None, locked: false, fails: 0, last_fail: None });

fn sess() -> std::sync::MutexGuard<'static, Sess> {
    SESS.lock().unwrap_or_else(|e| e.into_inner())
}

type Res = Result<(), (u16, String)>;

fn err(code: u16, m: &str) -> Res {
    Err((code, m.to_string()))
}

fn is_person(u: &User) -> bool {
    u.uid >= 1000 && u.uid < 60000 && !u.shell.ends_with("nologin") && !u.shell.ends_with("false")
}

fn group_line(g: &str) -> Option<String> {
    fs::read_to_string("/etc/group").ok()?.lines().find(|l| l.split(':').next() == Some(g)).map(String::from)
}

fn group_members(g: &str) -> Vec<String> {
    group_line(g)
        .and_then(|l| l.split(':').nth(3).map(|m| m.split(',').filter(|x| !x.is_empty()).map(String::from).collect()))
        .unwrap_or_default()
}

fn shadow_hash(name: &str) -> Option<String> {
    fs::read_to_string("/etc/shadow").ok()?.lines().find_map(|l| {
        let mut f = l.split(':');
        if f.next()? == name {
            f.next().map(String::from)
        } else {
            None
        }
    })
}

/// A hash starting with ! or * means the account is disabled.
fn disabled(h: &str) -> bool {
    h.starts_with('!') || h.starts_with('*')
}

fn has_password(name: &str) -> bool {
    shadow_hash(name).map(|h| !h.is_empty() && !disabled(&h)).unwrap_or(false)
}

/// The accounts that may sign in to the desktop.
fn people() -> Vec<User> {
    passwd().into_iter().filter(|u| is_person(u) && shadow_hash(&u.name).map(|h| !disabled(&h)).unwrap_or(false)).collect()
}

fn is_account(name: &str) -> bool {
    passwd().iter().any(|u| is_person(u) && u.name == name)
}

fn check_password(name: &str, pw: &str) -> bool {
    let h = match shadow_hash(name) {
        Some(h) => h,
        None => return false,
    };
    if h.is_empty() {
        return pw.is_empty();
    }
    if disabled(&h) {
        return false;
    }
    let (key, salt) = match (CString::new(pw), CString::new(h.as_str())) {
        (Ok(k), Ok(s)) => (k, s),
        _ => return false,
    };
    let out = {
        let _g = CRYPT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let r = unsafe { crypt(key.as_ptr(), salt.as_ptr()) };
        if r.is_null() {
            return false;
        }
        unsafe { std::ffi::CStr::from_ptr(r) }.to_bytes().to_vec()
    };
    // compare every byte, so the time taken does not show how much of the hash matched
    out.len() == h.len() && out.iter().zip(h.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0
}

fn account(u: &User, admins: &[String]) -> J {
    obj(vec![
        ("name", s(&u.name)),
        ("full", s(&u.full)),
        ("admin", J::Bool(admins.contains(&u.name))),
        ("hasPassword", J::Bool(has_password(&u.name))),
    ])
}

fn auth_state() -> J {
    let admins = group_members("sudo");
    let all = people();
    let (user, locked) = {
        let g = sess();
        (g.user.clone(), g.locked)
    };
    let me = user.and_then(|nm| all.iter().find(|u| u.name == nm).map(|u| account(u, &admins)));
    obj(vec![
        ("user", me.unwrap_or(J::Null)),
        ("locked", J::Bool(locked)),
        ("users", J::Arr(all.iter().map(|u| account(u, &admins)).collect())),
    ])
}

/// Seconds left before another password may be tried (after too many wrong ones).
fn wait_left() -> u64 {
    let g = sess();
    match g.last_fail {
        Some(t) if g.fails >= MAX_TRIES && t.elapsed().as_secs() < LOCKOUT => LOCKOUT - t.elapsed().as_secs(),
        _ => 0,
    }
}

fn wrong_password(msg: &str) -> Res {
    thread::sleep(Duration::from_secs(1)); // makes guessing slow
    let mut g = sess();
    if g.fails >= MAX_TRIES {
        g.fails = 0; // the wait is over: a fresh set of tries
    }
    g.fails += 1;
    g.last_fail = Some(Instant::now());
    let left = MAX_TRIES - g.fails;
    if left == 0 {
        return err(401, &format!("{}. Too many tries: wait {} seconds", msg, LOCKOUT));
    }
    err(401, msg)
}

fn throttled() -> Res {
    let left = wait_left();
    if left > 0 {
        return err(429, &format!("Too many wrong passwords. Try again in {} second{}", left, if left == 1 { "" } else { "s" }));
    }
    Ok(())
}

fn end_terms() {
    let mut ts = TERMS.lock().unwrap_or_else(|e| e.into_inner());
    for t in ts.iter() {
        unsafe { kill(t.pid, 1) };
    }
    ts.clear();
}

fn login(name: &str, pw: &str) -> Res {
    throttled()?;
    if !people().iter().any(|u| u.name == name) || !check_password(name, pw) {
        return wrong_password("Wrong password");
    }
    let other = {
        let mut g = sess();
        let other = g.user.as_deref().map(|u| u != name).unwrap_or(false);
        g.user = Some(name.into());
        g.locked = false;
        g.fails = 0;
        other
    };
    if other {
        end_terms();
    }
    eprintln!("halod: {} signed in", name);
    Ok(())
}

fn logout() {
    end_terms();
    let mut g = sess();
    if let Some(u) = g.user.take() {
        eprintln!("halod: {} signed out", u);
    }
    g.locked = false;
}

fn lock() -> Res {
    let mut g = sess();
    if g.user.is_none() {
        return err(401, "Nobody is signed in");
    }
    g.locked = true;
    Ok(())
}

fn unlock(pw: &str) -> Res {
    throttled()?;
    let name = match sess().user.clone() {
        Some(n) => n,
        None => return err(401, "Nobody is signed in"),
    };
    if !check_password(&name, pw) {
        return wrong_password("Wrong password");
    }
    let mut g = sess();
    g.locked = false;
    g.fails = 0;
    Ok(())
}

fn valid_name(nm: &str) -> bool {
    let b = nm.as_bytes();
    !b.is_empty() && b.len() <= 31 && b[0].is_ascii_lowercase() && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

fn clean_full(f: &str) -> String {
    f.chars().filter(|c| !c.is_control() && !":,=\\".contains(*c)).take(60).collect::<String>().trim().to_string()
}

fn me() -> Result<String, (u16, String)> {
    sess().user.clone().ok_or((401, "Sign in first".to_string()))
}

fn me_admin() -> Result<String, (u16, String)> {
    let m = me()?;
    if group_members("sudo").contains(&m) {
        Ok(m)
    } else {
        Err((403, "Only an administrator can do that".to_string()))
    }
}

fn check_new_password(pw: &str) -> Res {
    if !pw.is_empty() && pw.chars().count() < 4 {
        return err(400, "Use at least 4 characters, or leave it blank for no password");
    }
    if pw.contains('\n') || pw.contains('\r') {
        return err(400, "A password cannot contain line breaks");
    }
    Ok(())
}

fn set_password(name: &str, pw: &str) -> Res {
    check_new_password(pw)?;
    let r = if pw.is_empty() { run("passwd", &["-d", name]).map(|_| ()) } else { run_in("chpasswd", &[], &format!("{}:{}\n", name, pw)) };
    r.map_err(|e| (500, e))
}

fn existing_groups(want: &[&str]) -> String {
    want.iter().filter(|g| group_line(g).is_some()).cloned().collect::<Vec<_>>().join(",")
}

fn add_account(name: &str, full: &str, pw: &str, admin: bool) -> Res {
    me_admin()?;
    if !valid_name(name) {
        return err(400, "A username uses lowercase letters, digits, - and _, and starts with a letter");
    }
    if passwd().iter().any(|u| u.name == name) || group_line(name).is_some() {
        return err(409, "That username is already taken");
    }
    check_new_password(pw)?;
    let _g = ACCT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let full = clean_full(full);
    let mut groups = existing_groups(USER_GROUPS);
    if admin {
        groups = if groups.is_empty() { "sudo".into() } else { groups + ",sudo" };
    }
    let mut args = vec!["-m", "-s", "/bin/bash", "-c", full.as_str()];
    if !groups.is_empty() {
        args.push("-G");
        args.push(groups.as_str());
    }
    args.push(name);
    run("useradd", &args).map_err(|e| (500, e))?;
    if let Err(e) = set_password(name, pw) {
        let _ = run("userdel", &["-r", name]);
        return Err(e);
    }
    save_accounts();
    eprintln!("halod: added account {}", name);
    Ok(())
}

fn remove_account(name: &str) -> Res {
    let m = me_admin()?;
    if name == m {
        return err(400, "You cannot remove the account you are signed in to");
    }
    if name == "halo" {
        return err(400, "The Halo account runs the desktop itself, so it cannot be removed");
    }
    if !is_account(name) {
        return err(404, "No such account");
    }
    let _g = ACCT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = run("pkill", &["-KILL", "-u", name]); // anything they left running
    thread::sleep(Duration::from_millis(300));
    let r = run("userdel", &["-r", name]);
    if passwd().iter().any(|u| u.name == name) {
        return Err((500, r.err().unwrap_or_else(|| "Could not remove the account".into())));
    }
    let _ = fs::remove_file(user_store(name));
    save_accounts();
    eprintln!("halod: removed account {}", name);
    Ok(())
}

fn update_account(name: &str, full: Option<&str>, admin: Option<bool>) -> Res {
    let m = me()?;
    if !is_account(name) {
        return err(404, "No such account");
    }
    let admins = group_members("sudo");
    let i_admin = admins.contains(&m);
    if name != m && !i_admin {
        return err(403, "Only an administrator can do that");
    }
    let _g = ACCT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = full {
        run("usermod", &["-c", &clean_full(f), name]).map_err(|e| (500, e))?;
    }
    if let Some(a) = admin {
        if !i_admin {
            return err(403, "Only an administrator can do that");
        }
        let now = admins.iter().any(|x| x == name);
        if now && !a && admins.iter().filter(|x| is_account(x)).count() <= 1 {
            return err(400, "Halo needs at least one administrator");
        }
        if now != a {
            run("gpasswd", &[if a { "-a" } else { "-d" }, name, "sudo"]).map_err(|e| (500, e))?;
        }
    }
    save_accounts();
    Ok(())
}

fn change_password(name: &str, old: &str, new: &str) -> Res {
    let m = me()?;
    if !is_account(name) {
        return err(404, "No such account");
    }
    if name == m {
        throttled()?;
        if has_password(name) && !check_password(name, old) {
            return wrong_password("Your current password is wrong");
        }
    } else {
        me_admin()?;
    }
    let _g = ACCT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_password(name, new)?;
    save_accounts();
    Ok(())
}

fn accounts_file() -> PathBuf {
    Path::new(DATA_DIR).join("accounts.json")
}

/// Keep a copy of the accounts on the data drive: a live system forgets /etc at every boot.
fn save_accounts() {
    let admins = group_members("sudo");
    let v: Vec<J> = passwd()
        .into_iter()
        .filter(|u| is_person(u))
        .map(|u| {
            obj(vec![
                ("name", s(&u.name)),
                ("uid", n(u.uid as f64)),
                ("full", s(&u.full)),
                ("admin", J::Bool(admins.contains(&u.name))),
                ("hash", s(&shadow_hash(&u.name).unwrap_or_default())),
            ])
        })
        .collect();
    let tmp = Path::new(DATA_DIR).join("accounts.json.tmp");
    let _ = fs::remove_file(&tmp);
    let ok = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).and_then(|mut f| f.write_all(dump(&J::Arr(v)).as_bytes()));
    if ok.is_ok() {
        let _ = fs::rename(&tmp, accounts_file());
    }
}

/// At boot, bring back accounts saved on the data drive.
fn restore_accounts() {
    let saved = match fs::read(accounts_file()).ok().and_then(|b| parse(&b)) {
        Some(J::Arr(v)) => v,
        _ => return,
    };
    let _g = ACCT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for a in saved {
        let name = a.get("name").and_then(J::as_str).unwrap_or("").to_string();
        let hash = a.get("hash").and_then(J::as_str).unwrap_or("").to_string();
        if !valid_name(&name) || hash.contains(':') || hash.contains('\n') {
            continue;
        }
        if !passwd().iter().any(|u| u.name == name) {
            let full = clean_full(a.get("full").and_then(J::as_str).unwrap_or(""));
            let uid = a.get("uid").and_then(J::as_num).unwrap_or(0.0) as u32;
            let uid_s = uid.to_string();
            let groups = existing_groups(USER_GROUPS);
            let mut args = vec!["-m", "-s", "/bin/bash", "-c", full.as_str()];
            if !groups.is_empty() {
                args.push("-G");
                args.push(groups.as_str());
            }
            if uid >= 1000 && !passwd().iter().any(|u| u.uid == uid) {
                args.push("-u");
                args.push(uid_s.as_str());
            }
            args.push(name.as_str());
            if run("useradd", &args).is_err() {
                continue;
            }
        }
        let _ = if hash.is_empty() { run("passwd", &["-d", &name]).map(|_| ()) } else { run_in("chpasswd", &["-e"], &format!("{}:{}\n", name, hash)) };
        let admin = a.get("admin").and_then(J::as_bool).unwrap_or(false);
        if admin != group_members("sudo").contains(&name) {
            let _ = run("gpasswd", &[if admin { "-a" } else { "-d" }, &name, "sudo"]);
        }
    }
    eprintln!("halod: restored saved accounts");
}

// ---------------------------------------------------------------- installer
// Copies the running live system onto a disk and makes it boot on its own:
// GPT with a 512 MB EFI partition and an ext4 root, systemd-boot as the boot loader.
// The people, settings and files of this session come along.

const TARGET: &str = "/mnt/halo-target";
const MIN_DISK: f64 = 8e9;

struct Inst {
    state: &'static str, // idle, running, done, failed
    step: String,
    pct: f64,
    error: String,
    disk: String,
}

static INST: Mutex<Inst> = Mutex::new(Inst { state: "idle", step: String::new(), pct: 0.0, error: String::new(), disk: String::new() });

fn inst() -> std::sync::MutexGuard<'static, Inst> {
    INST.lock().unwrap_or_else(|e| e.into_inner())
}

/// Running from the USB stick (root is the live system's overlay) rather than an installed disk.
fn is_live() -> bool {
    fs::read_to_string("/proc/mounts").unwrap_or_default().lines().any(|l| {
        let f: Vec<&str> = l.split(' ').collect();
        f.len() > 2 && f[1] == "/" && f[2] == "overlay"
    })
}

fn install_src() -> String {
    std::env::var("HALOD_INSTALL_SRC").unwrap_or_else(|_| "/run/live/rootfs/filesystem.squashfs".into())
}

fn install_boot() -> String {
    std::env::var("HALOD_INSTALL_BOOT").unwrap_or_else(|_| "/run/live/medium/live".into())
}

fn test_disk() -> Option<String> {
    std::env::var("HALOD_TEST_DISK").ok()
}

fn json_num(j: Option<&J>) -> f64 {
    match j {
        Some(J::Num(x)) => *x,
        Some(J::Str(t)) => t.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn json_true(j: Option<&J>) -> bool {
    match j {
        Some(J::Bool(b)) => *b,
        Some(J::Str(t)) => t == "1",
        Some(J::Num(x)) => *x != 0.0,
        _ => false,
    }
}

/// The disk Halo was started from (never offered as a target).
fn boot_disk() -> Option<String> {
    let src = run("findmnt", &["-no", "SOURCE", "/run/live/medium"]).ok()?.trim().to_string();
    if src.is_empty() {
        return None;
    }
    let pk = run("lsblk", &["-no", "PKNAME", &src]).unwrap_or_default().trim().to_string();
    Some(if pk.is_empty() { src.trim_start_matches("/dev/").to_string() } else { pk })
}

/// What is on a disk now, so the person knows what they are about to erase.
fn disk_contents(path: &str) -> Vec<J> {
    let out = run("lsblk", &["-J", "-b", "-o", "NAME,FSTYPE,LABEL,SIZE,MOUNTPOINT", path]).unwrap_or_default();
    let mut v = Vec::new();
    if let Some(J::Arr(devs)) = parse(out.as_bytes()).and_then(|j| j.get("blockdevices").cloned()) {
        for d in devs {
            if let Some(J::Arr(kids)) = d.get("children") {
                for k in kids {
                    v.push(obj(vec![
                        ("fs", s(k.get("fstype").and_then(J::as_str).unwrap_or(""))),
                        ("label", s(k.get("label").and_then(J::as_str).unwrap_or(""))),
                        ("size", n(json_num(k.get("size")))),
                        ("mounted", J::Bool(k.get("mountpoint").and_then(J::as_str).map(|m| !m.is_empty()).unwrap_or(false))),
                    ]));
                }
            }
        }
    }
    v
}

fn disks() -> Vec<J> {
    let out = run("lsblk", &["-J", "-b", "-d", "-o", "NAME,SIZE,TYPE,MODEL,TRAN,RM,RO"]).unwrap_or_default();
    let test = test_disk();
    let boot = boot_disk();
    let mut v = Vec::new();
    let list = match parse(out.as_bytes()).and_then(|j| j.get("blockdevices").cloned()) {
        Some(J::Arr(l)) => l,
        _ => return v,
    };
    for d in list {
        let name = d.get("name").and_then(J::as_str).unwrap_or("").to_string();
        let path = format!("/dev/{}", name);
        let is_test = test.as_deref() == Some(path.as_str());
        if test.is_some() && !is_test {
            continue; // testing: never offer a real drive
        }
        if d.get("type").and_then(J::as_str) != Some("disk") && !is_test {
            continue;
        }
        if name.starts_with("zram") {
            continue;
        }
        let size = json_num(d.get("size"));
        let parts = disk_contents(&path);
        let mounted = parts.iter().any(|p| json_true(p.get("mounted")));
        let why = if boot.as_deref() == Some(name.as_str()) {
            "Halo is running from this drive"
        } else if json_true(d.get("ro")) {
            "This drive is read-only"
        } else if size < MIN_DISK {
            "Too small: Halo needs at least 8 GB"
        } else if mounted {
            "In use: one of its partitions is open"
        } else {
            ""
        };
        v.push(obj(vec![
            ("name", s(&name)),
            ("path", s(&path)),
            ("size", n(size)),
            ("model", s(d.get("model").and_then(J::as_str).unwrap_or("").trim())),
            ("tran", s(d.get("tran").and_then(J::as_str).unwrap_or(""))),
            ("removable", J::Bool(json_true(d.get("rm")))),
            ("parts", J::Arr(parts)),
            ("why", s(why)),
        ]));
    }
    v
}

fn install_info() -> J {
    let g = inst();
    obj(vec![
        ("state", s(g.state)),
        ("step", s(&g.step)),
        ("percent", n((g.pct * 10.0).round() / 10.0)),
        ("error", s(&g.error)),
        ("disk", s(&g.disk)),
        ("live", J::Bool(is_live() || test_disk().is_some())),
        ("efi", J::Bool(Path::new("/sys/firmware/efi").exists() || test_disk().is_some())),
    ])
}

fn install_start(disk: &str, confirm: &str) -> Res {
    me_admin()?;
    let is_test = test_disk().as_deref() == Some(disk);
    if !is_test && !is_live() {
        return err(400, "Halo is already installed on this computer");
    }
    if !is_test && !Path::new("/sys/firmware/efi").exists() {
        return err(400, "This computer started Halo in legacy BIOS mode. Halo installs for UEFI only: turn on UEFI boot in the firmware settings and start Halo again");
    }
    let d = match disks().into_iter().find(|d| d.get("path").and_then(J::as_str) == Some(disk)) {
        Some(d) => d,
        None => return err(404, "That drive was not found"),
    };
    let why = d.get("why").and_then(J::as_str).unwrap_or("");
    if !why.is_empty() {
        return err(400, why);
    }
    if confirm != disk.trim_start_matches("/dev/") {
        return err(400, "Type the drive's name exactly to confirm");
    }
    if !Path::new(&install_src()).join("usr/bin").is_dir() || !Path::new(&install_boot()).join("vmlinuz").is_file() {
        return err(500, "Halo's system files were not found. Start Halo from its USB drive to install it");
    }
    {
        let mut g = inst();
        if g.state == "running" {
            return err(409, "An installation is already running");
        }
        g.state = "running";
        g.step = "Starting".into();
        g.pct = 0.0;
        g.error.clear();
        g.disk = disk.into();
    }
    let disk = disk.to_string();
    thread::spawn(move || {
        let r = install_steps(&disk, is_test);
        let _ = run("umount", &["-R", TARGET]);
        let mut g = inst();
        match r {
            Ok(_) => {
                g.state = "done";
                g.pct = 100.0;
                g.step = "Done".into();
                eprintln!("halod: installed Halo on {}", disk);
            }
            Err(e) => {
                eprintln!("halod: install failed: {}", e);
                g.state = "failed";
                g.error = e;
            }
        }
    });
    Ok(())
}

fn step(what: &str, pct: f64) {
    let mut g = inst();
    if g.step != what {
        eprintln!("halod: install: {}", what);
    }
    g.step = what.into();
    g.pct = pct;
}

fn partition(disk: &str, k: u32) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{}p{}", disk, k)
    } else {
        format!("{}{}", disk, k)
    }
}

fn used_bytes(p: &str) -> f64 {
    run("df", &["-B1", "--output=used", p]).ok().and_then(|o| o.lines().nth(1).and_then(|l| l.trim().parse().ok())).unwrap_or(0.0)
}

fn uuid(dev: &str) -> Result<String, String> {
    let u = run("blkid", &["-s", "UUID", "-o", "value", dev])?.trim().to_string();
    if u.is_empty() {
        Err(format!("{} has no UUID", dev))
    } else {
        Ok(u)
    }
}

fn put(path: &str, text: &str) -> Result<(), String> {
    let p = Path::new(path);
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| format!("{}: {}", d.display(), e))?;
    }
    fs::write(p, text).map_err(|e| format!("{}: {}", path, e))
}

fn copy_file(from: &str, to: &str) -> Result<(), String> {
    if let Some(d) = Path::new(to).parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::copy(from, to).map(|_| ()).map_err(|e| format!("copying {}: {}", from, e))
}

fn install_steps(disk: &str, test: bool) -> Result<(), String> {
    let src = install_src();
    let boot = install_boot();
    let t = |p: &str| format!("{}{}", TARGET, p);

    step("Measuring the system", 1.0);
    let total: f64 = run("du", &["-sbx", &src])?.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(3e9);

    step("Partitioning the drive", 3.0);
    let _ = run("umount", &["-R", TARGET]);
    run("wipefs", &["-a", disk])?;
    run_in(
        "sfdisk",
        &["-q", "--wipe", "always", disk],
        "label: gpt\nsize=512MiB, type=C12A7328-F81F-11D2-BA4B-00A0C93EC93B, name=\"EFI\"\ntype=0FC63DAF-8483-4772-8E79-3D69D8477DE4, name=\"Halo\"\n",
    )?;
    let _ = run("udevadm", &["settle"]);
    let (esp, root) = (partition(disk, 1), partition(disk, 2));
    for _ in 0..50 {
        if Path::new(&root).exists() {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }

    step("Formatting", 5.0);
    run("mkfs.vfat", &["-F", "32", "-n", "HALOEFI", &esp])?;
    run("mkfs.ext4", &["-F", "-q", "-L", "Halo", &root])?;
    fs::create_dir_all(TARGET).map_err(|e| e.to_string())?;
    run("mount", &[&root, TARGET])?;

    step("Copying Halo", 6.0);
    let base = used_bytes(TARGET);
    let log = File::create("/tmp/halo-install-copy.log").map_err(|e| e.to_string())?;
    let mut cp = Command::new("cp").arg("-a").arg(format!("{}/.", src)).arg(TARGET).stdout(Stdio::null()).stderr(Stdio::from(log)).spawn().map_err(|e| e.to_string())?;
    loop {
        match cp.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(Some(_)) => {
                let e = fs::read_to_string("/tmp/halo-install-copy.log").unwrap_or_default();
                return Err(format!("Copying failed: {}", e.lines().last().unwrap_or("cp failed")));
            }
            Ok(None) => {
                let done = ((used_bytes(TARGET) - base) / total).max(0.0).min(0.99);
                step("Copying Halo", 6.0 + 84.0 * done);
                thread::sleep(Duration::from_secs(1));
            }
            Err(e) => return Err(e.to_string()),
        }
    }

    step("Bringing your accounts and files", 90.0);
    for f in ["passwd", "shadow", "group", "gshadow", "subuid", "subgid"] {
        let from = format!("/etc/{}", f);
        if Path::new(&from).exists() {
            copy_file(&from, &t(&format!("/etc/{}", f)))?;
        }
    }
    run("cp", &["-a", "/home/.", &t("/home/")])?;
    fs::create_dir_all(t(DATA_DIR)).map_err(|e| e.to_string())?;
    let _ = run("cp", &["-a", &format!("{}/.", DATA_DIR), &t(&format!("{}/", DATA_DIR))]);

    step("Setting up the system", 92.0);
    let (ru, eu) = (uuid(&root)?, uuid(&esp)?);
    put(&t("/etc/fstab"), &format!("# Written by the Halo installer\nUUID={} / ext4 errors=remount-ro 0 1\nUUID={} /boot/efi vfat umask=0077 0 2\n", ru, eu))?;
    put(&t("/etc/hostname"), "halo\n")?;
    put(&t("/etc/hosts"), "127.0.0.1\tlocalhost\n127.0.1.1\thalo\n::1\tlocalhost ip6-localhost ip6-loopback\n")?;
    put(&t("/etc/machine-id"), "")?; // a new id is made at first boot

    step("Installing the boot loader", 94.0);
    let espm = t("/boot/efi");
    fs::create_dir_all(&espm).map_err(|e| e.to_string())?;
    run("mount", &[&esp, &espm])?;
    let loader = "/usr/lib/systemd/boot/efi/systemd-bootx64.efi";
    copy_file(loader, &format!("{}/EFI/BOOT/BOOTX64.EFI", espm))?; // what firmware starts when it has no boot entry
    copy_file(loader, &format!("{}/EFI/systemd/systemd-bootx64.efi", espm))?;
    copy_file(&format!("{}/vmlinuz", boot), &format!("{}/halo/vmlinuz", espm))?;
    copy_file(&format!("{}/initrd.img", boot), &format!("{}/halo/initrd.img", espm))?;
    // The mini kernel is a Multiboot2 kernel, which systemd-boot cannot load; the ISO carries it
    // inside a small GRUB EFI program (halo-mini.efi) that systemd-boot can start instead.
    let mini = format!("{}/halo-mini.efi", boot);
    let has_mini = Path::new(&mini).is_file();
    if has_mini { copy_file(&mini, &format!("{}/halo/mini.efi", espm))?; }
    // with a second system to choose, show the menu for 2 seconds, as the USB drive does
    put(&format!("{}/loader/loader.conf", espm), &format!("default halo.conf\ntimeout {}\neditor no\n", if has_mini { 2 } else { 0 }))?;
    let entry = |title: &str, key: &str, extra: &str| format!("title {}\nsort-key {}\nlinux /halo/vmlinuz\ninitrd /halo/initrd.img\noptions root=UUID={} rw loglevel=3 {}\n", title, key, ru, extra);
    put(&format!("{}/loader/entries/halo.conf", espm), &entry("Halo OS", "halo-1", "quiet splash vt.global_cursor_default=0"))?;
    put(&format!("{}/loader/entries/halo-safe.conf", espm), &entry("Halo OS (safe graphics)", "halo-2", "nomodeset"))?;
    if has_mini {
        put(&format!("{}/loader/entries/halo-mini.conf", espm), "title Halo Mini Kernel (written from scratch)\nsort-key halo-3\nefi /halo/mini.efi\n")?;
    }
    if !test {
        // a named entry in the firmware's boot menu; the fallback path above works without it
        let _ = run("efibootmgr", &["-q", "-c", "-d", disk, "-p", "1", "-L", "Halo OS", "-l", "\\EFI\\systemd\\systemd-bootx64.efi"]);
    }

    step("Finishing", 98.0);
    let _ = run("sync", &[]);
    Ok(())
}

// ---------------------------------------------------------------- terminal
// A real login shell in a pseudo-terminal. The page polls for output (long poll) and posts keystrokes.

const O_RDWR: i32 = 2;
const O_NOCTTY: i32 = 0o400;
const O_CLOEXEC: i32 = 0o2000000;
const TIOCSWINSZ: u64 = 0x5414;
const TIOCSCTTY: u64 = 0x540E;
const MAX_TERMS: usize = 10;
const TERM_BUF: usize = 2 << 20;

#[repr(C)]
struct WinSize {
    row: u16,
    col: u16,
    xpx: u16,
    ypx: u16,
}

struct Term {
    id: u64,
    pid: i32,
    master: File,
    out: Mutex<(Vec<u8>, bool)>, // pending output, shell still running
    cv: Condvar,
    seen: Mutex<Instant>,
}

static TERMS: Mutex<Vec<Arc<Term>>> = Mutex::new(Vec::new());
static NEXT_TERM: AtomicU64 = AtomicU64::new(1);

fn set_size(fd: i32, cols: u16, rows: u16) {
    let ws = WinSize { row: rows.max(2), col: cols.max(10), xpx: 0, ypx: 0 };
    unsafe { ioctl(fd, TIOCSWINSZ, &ws as *const WinSize) };
}

fn b64(d: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(d.len() * 4 / 3 + 4);
    for c in d.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { T[(v >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}

/// End shells that are finished or whose window stopped polling (page closed or reloaded).
fn reap_terms() {
    let mut ts = TERMS.lock().unwrap();
    ts.retain(|t| {
        let idle = t.seen.lock().unwrap().elapsed() > Duration::from_secs(90);
        let dead = !t.out.lock().unwrap().1;
        if idle && !dead {
            unsafe { kill(t.pid, 1) }; // SIGHUP, like closing a terminal window
        }
        !(idle || dead && t.out.lock().unwrap().0.is_empty())
    });
}

fn term_get(b: &J) -> Option<Arc<Term>> {
    let id = b.get("id").and_then(J::as_num)? as u64;
    let t = TERMS.lock().unwrap().iter().find(|t| t.id == id).cloned()?;
    *t.seen.lock().unwrap() = Instant::now();
    Some(t)
}

fn term_open(cols: u16, rows: u16) -> Result<u64, String> {
    reap_terms();
    if TERMS.lock().unwrap().len() >= MAX_TERMS {
        return Err("Too many terminals open".into());
    }
    let u = desktop_user().ok_or("No user account to run the shell as")?;
    let m = unsafe { posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC) };
    if m < 0 {
        return Err("No pseudo-terminal available".into());
    }
    let master = unsafe { File::from_raw_fd(m) };
    let mut name = [0u8; 128];
    if unsafe { grantpt(m) } != 0 || unsafe { unlockpt(m) } != 0 || unsafe { ptsname_r(m, name.as_mut_ptr(), name.len()) } != 0 {
        return Err("Could not set up the terminal".into());
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(0);
    let slave_path = String::from_utf8_lossy(&name[..end]).into_owned();
    set_size(m, cols, rows);
    let slave = fs::OpenOptions::new().read(true).write(true).custom_flags(O_NOCTTY).open(&slave_path).map_err(|e| e.to_string())?;
    let io = |f: &File| f.try_clone().map(Stdio::from).map_err(|e| e.to_string());
    let shell = if Path::new(&u.shell).exists() && !u.shell.ends_with("nologin") { u.shell.clone() } else { "/bin/bash".into() };
    let home = if Path::new(&u.home).is_dir() { u.home.clone() } else { "/".into() };
    let mut cmd = Command::new(&shell);
    // Interactive (not login) shell: ~/.bash_profile starts the desktop, ~/.bashrc sets up the prompt.
    cmd.arg("-i")
        .env_clear()
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("LANG", "C.UTF-8")
        .env("HOME", &home)
        .env("USER", &u.name)
        .env("LOGNAME", &u.name)
        .env("SHELL", &shell)
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .current_dir(&home)
        .stdin(io(&slave)?)
        .stdout(io(&slave)?)
        .stderr(io(&slave)?);
    // In the child: new session with the terminal as its controlling tty, then drop root.
    let switch = if unsafe { getuid() } == 0 { Some((CString::new(u.name.clone()).map_err(|_| "bad user name")?, u.uid, u.gid)) } else { None };
    unsafe {
        cmd.pre_exec(move || {
            if setsid() < 0 || ioctl(0, TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if let Some((n, uid, gid)) = &switch {
                if initgroups(n.as_ptr() as *const u8, *gid) != 0 || setgid(*gid) != 0 || setuid(*uid) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("Could not start {}: {}", shell, e))?;
    drop(slave);
    let t = Arc::new(Term {
        id: NEXT_TERM.fetch_add(1, Ordering::Relaxed),
        pid: child.id() as i32,
        master: master.try_clone().map_err(|e| e.to_string())?,
        out: Mutex::new((Vec::new(), true)),
        cv: Condvar::new(),
        seen: Mutex::new(Instant::now()),
    });
    thread::spawn(move || {
        let _ = child.wait();
    });
    let r = t.clone();
    let mut rd = master;
    thread::spawn(move || {
        let mut buf = [0u8; 16384];
        loop {
            let got = rd.read(&mut buf);
            let mut o = r.out.lock().unwrap();
            match got {
                Ok(k) if k > 0 => {
                    o.0.extend_from_slice(&buf[..k]);
                    if o.0.len() > TERM_BUF {
                        let cut = o.0.len() - TERM_BUF;
                        o.0.drain(..cut);
                    }
                    r.cv.notify_all();
                }
                _ => {
                    o.1 = false; // EIO once the shell and everything it started have exited
                    r.cv.notify_all();
                    return;
                }
            }
        }
    });
    let id = t.id;
    TERMS.lock().unwrap().push(t);
    Ok(id)
}

fn term_read(t: &Term) -> J {
    let mut o = t.out.lock().unwrap();
    if o.0.is_empty() && o.1 {
        o = t.cv.wait_timeout(o, Duration::from_secs(20)).unwrap().0;
        if !o.0.is_empty() {
            drop(o);
            thread::sleep(Duration::from_millis(8)); // gather a burst of output into one reply
            o = t.out.lock().unwrap();
        }
    }
    let data = b64(&o.0);
    o.0.clear();
    obj(vec![("data", s(&data)), ("alive", J::Bool(o.1))])
}

// ---------------------------------------------------------------- processes

struct CpuPrev {
    total: u64,
    idle: u64,
    procs: Vec<(i32, u64)>,
}
static CPU_PREV: Mutex<CpuPrev> = Mutex::new(CpuPrev { total: 0, idle: 0, procs: Vec::new() });

fn proc_uid(pid: i32) -> Option<u32> {
    let st = fs::read_to_string(format!("/proc/{}/status", pid)).ok()?;
    st.lines().find(|l| l.starts_with("Uid:"))?.split_whitespace().nth(1)?.parse().ok()
}

/// Every process from /proc, with its share of the whole machine's CPU since the last call.
fn procs() -> J {
    let mut prev = CPU_PREV.lock().unwrap();
    let cpu_line = fs::read_to_string("/proc/stat").unwrap_or_default();
    let f: Vec<u64> = cpu_line.lines().next().unwrap_or("").split_whitespace().skip(1).take(8).filter_map(|x| x.parse().ok()).collect();
    let total: u64 = f.iter().sum();
    let idle = f.get(3).copied().unwrap_or(0) + f.get(4).copied().unwrap_or(0);
    let dt = total.saturating_sub(prev.total);
    let busy = if prev.total > 0 && dt > 0 { 100.0 * (1.0 - idle.saturating_sub(prev.idle) as f64 / dt as f64) } else { 0.0 };
    let users: BTreeMap<u32, String> = passwd().into_iter().map(|u| (u.uid, u.name)).collect();
    let mine = desktop_user().map(|u| u.uid);
    let me = std::process::id() as i32;
    let mut now = Vec::new();
    let mut list = Vec::new();
    for e in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let pid: i32 = match e.file_name().to_str().and_then(|x| x.parse().ok()) {
            Some(p) => p,
            None => continue,
        };
        let stat = match fs::read_to_string(format!("/proc/{}/stat", pid)) {
            Ok(t) => t,
            Err(_) => continue, // ended while we looked
        };
        let (open, close) = match (stat.find('('), stat.rfind(')')) {
            (Some(a), Some(b)) if b > a => (a, b),
            _ => continue,
        };
        let name = &stat[open + 1..close];
        let r: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let num = |i: usize| r.get(i).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        let ticks = num(11) + num(12);
        now.push((pid, ticks));
        let before = prev.procs.iter().find(|p| p.0 == pid).map(|p| p.1);
        let cpu = match before {
            Some(b) if dt > 0 => 100.0 * ticks.saturating_sub(b) as f64 / dt as f64,
            _ => 0.0,
        };
        let ppid = num(1) as i32;
        let raw = fs::read(format!("/proc/{}/cmdline", pid)).unwrap_or_default();
        let mut cmd = String::from_utf8_lossy(&raw).replace('\0', " ").trim().to_string();
        if cmd.len() > 300 {
            let mut cut = 300;
            while !cmd.is_char_boundary(cut) {
                cut -= 1;
            }
            cmd.truncate(cut);
        }
        let uid = proc_uid(pid).unwrap_or(0);
        list.push(obj(vec![
            ("pid", n(pid as f64)),
            ("ppid", n(ppid as f64)),
            ("name", s(name)),
            ("cmd", s(&cmd)),
            ("user", s(users.get(&uid).map(|x| x.as_str()).unwrap_or("?"))),
            ("state", s(r.first().copied().unwrap_or("?"))),
            ("cpu", n((cpu * 10.0).round() / 10.0)),
            ("mem", n((num(21) * 4096) as f64)),
            ("threads", n(num(17) as f64)),
            ("kernel", J::Bool(raw.is_empty() && (ppid == 2 || pid == 2))),
            ("mine", J::Bool(Some(uid) == mine && pid != me)),
        ]));
    }
    *prev = CpuPrev { total, idle, procs: now };
    drop(prev);
    let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mem = |k: &str| meminfo.lines().find(|l| l.starts_with(k)).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) * 1024.0;
    obj(vec![
        ("cpu", n((busy * 10.0).round() / 10.0)),
        ("cpus", n(thread::available_parallelism().map(|c| c.get() as f64).unwrap_or(1.0))),
        ("memTotal", n(mem("MemTotal:"))),
        ("memAvailable", n(mem("MemAvailable:"))),
        ("procs", J::Arr(list)),
    ])
}

fn end_process(pid: i32, force: bool) -> Result<(), (u16, &'static str)> {
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err((403, "Halo can't end that process"));
    }
    let uid = proc_uid(pid).ok_or((404, "That process has already ended"))?;
    if Some(uid) != desktop_user().map(|u| u.uid) {
        return Err((403, "That's a system process. Ending it could stop Halo from working."));
    }
    if unsafe { kill(pid, if force { 9 } else { 15 }) } != 0 {
        return Err((500, "Could not end it"));
    }
    Ok(())
}

// ---------------------------------------------------------------- routes

fn reply(st: &mut TcpStream, r: Result<(), (u16, String)>) {
    match r {
        Ok(_) => send_json(st, 200, &auth_state()),
        Err((c, m)) => fail(st, c, &m),
    }
}

fn api(st: &mut TcpStream, req: &Req) {
    let b = req.json();
    let p = req.path.as_str();
    let public = p == "/api/auth" || p.starts_with("/api/auth/") || ["/api/status", "/api/power", "/api/poweroff", "/api/reboot"].contains(&p);
    if !public && unsafe { getuid() } == 0 {
        let (signed_in, locked) = {
            let g = sess();
            (g.user.is_some(), g.locked)
        };
        if !signed_in {
            return fail(st, 401, "Sign in first");
        }
        // the terminal keeps polling behind the lock screen, so its shells stay alive
        if locked && p != "/api/term/read" {
            return fail(st, 423, "The screen is locked");
        }
    }
    let arg = |k: &str| b.get(k).and_then(J::as_str).unwrap_or("").to_string();
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/auth") => send_json(st, 200, &auth_state()),
        ("POST", "/api/auth/login") => reply(st, login(&arg("name"), &arg("password"))),
        ("POST", "/api/auth/unlock") => reply(st, unlock(&arg("password"))),
        ("POST", "/api/auth/lock") => reply(st, lock()),
        ("POST", "/api/auth/logout") => {
            logout();
            reply(st, Ok(()))
        }
        ("POST", "/api/accounts/add") => reply(st, add_account(&arg("name"), &arg("full"), &arg("password"), b.get("admin").and_then(J::as_bool).unwrap_or(false))),
        ("POST", "/api/accounts/remove") => reply(st, remove_account(&arg("name"))),
        ("POST", "/api/accounts/update") => reply(st, update_account(&arg("name"), b.get("full").and_then(J::as_str), b.get("admin").and_then(J::as_bool))),
        ("GET", "/api/install") => send_json(st, 200, &install_info()),
        ("GET", "/api/install/disks") => send_json(st, 200, &J::Arr(disks())),
        ("POST", "/api/install/start") => match install_start(&arg("disk"), &arg("confirm")) {
            Ok(_) => send_json(st, 200, &install_info()),
            Err((c, m)) => fail(st, c, &m),
        },
        ("POST", "/api/accounts/password") => reply(st, change_password(&arg("name"), &arg("old"), &arg("new"))),
        ("GET", "/api/status") => send_json(st, 200, &status()),
        ("GET", "/api/wifi") => match wifi_scan() {
            Ok(j) => send_json(st, 200, &j),
            Err(e) => fail(st, 502, &e),
        },
        ("POST", "/api/wifi/connect") => {
            let ssid = b.get("ssid").and_then(J::as_str).unwrap_or("");
            let pw = b.get("password").and_then(J::as_str).unwrap_or("");
            if ssid.is_empty() {
                return fail(st, 400, "Pick a network");
            }
            let mut args = vec!["-w", "25", "device", "wifi", "connect", ssid];
            if !pw.is_empty() {
                args.push("password");
                args.push(pw);
            }
            match run("nmcli", &args) {
                Ok(_) => ok(st),
                Err(e) => fail(st, 502, &e),
            }
        }
        ("POST", "/api/wifi/radio") => {
            let on = b.get("on").and_then(J::as_bool).unwrap_or(true);
            match run("nmcli", &["radio", "wifi", if on { "on" } else { "off" }]) {
                Ok(_) => ok(st),
                Err(e) => fail(st, 502, &e),
            }
        }
        ("POST", "/api/volume") => {
            let mut r = Ok(String::new());
            if let Some(l) = b.get("level").and_then(J::as_num) {
                let lv = format!("{}%", l.clamp(0.0, 100.0).round());
                r = run("amixer", &["-q", "-M", "set", "Master", &lv, "unmute"]);
            }
            if let Some(m) = b.get("muted").and_then(J::as_bool) {
                r = r.and(run("amixer", &["-q", "set", "Master", if m { "mute" } else { "unmute" }]));
            }
            match r {
                Ok(_) => ok(st),
                Err(e) => fail(st, 502, &e),
            }
        }
        ("POST", "/api/brightness") => {
            let level = b.get("level").and_then(J::as_num).unwrap_or(100.0).clamp(5.0, 100.0);
            match backlight() {
                Some((d, _, max)) => match fs::write(d.join("brightness"), format!("{}", (max * level / 100.0).round().max(1.0) as u64)) {
                    Ok(_) => ok(st),
                    Err(_) => fail(st, 500, "Could not set brightness"),
                },
                None => fail(st, 404, "This screen has no adjustable backlight"),
            }
        }
        ("POST", "/api/term/open") => {
            let dim = |k: &str, d: f64| b.get(k).and_then(J::as_num).unwrap_or(d).clamp(2.0, 1000.0) as u16;
            match term_open(dim("cols", 80.0), dim("rows", 24.0)) {
                Ok(id) => send_json(st, 200, &obj(vec![("id", n(id as f64))])),
                Err(e) => fail(st, 500, &e),
            }
        }
        ("POST", "/api/term/read") | ("POST", "/api/term/write") | ("POST", "/api/term/resize") | ("POST", "/api/term/close") => {
            let t = match term_get(&b) {
                Some(t) => t,
                None => return fail(st, 404, "That terminal has closed"),
            };
            match req.path.as_str() {
                "/api/term/read" => send_json(st, 200, &term_read(&t)),
                "/api/term/write" => {
                    let d = b.get("data").and_then(J::as_str).unwrap_or("");
                    match (&t.master).write_all(d.as_bytes()) {
                        Ok(_) => ok(st),
                        Err(_) => fail(st, 410, "The shell has exited"),
                    }
                }
                "/api/term/resize" => {
                    let dim = |k: &str| b.get(k).and_then(J::as_num).unwrap_or(0.0).clamp(2.0, 1000.0) as u16;
                    set_size(std::os::unix::io::AsRawFd::as_raw_fd(&t.master), dim("cols"), dim("rows"));
                    ok(st)
                }
                _ => {
                    unsafe { kill(t.pid, 1) };
                    TERMS.lock().unwrap().retain(|x| x.id != t.id);
                    ok(st)
                }
            }
        }
        ("GET", "/api/procs") => send_json(st, 200, &procs()),
        ("POST", "/api/procs/kill") => {
            let pid = b.get("pid").and_then(J::as_num).unwrap_or(0.0) as i32;
            match end_process(pid, b.get("force").and_then(J::as_bool).unwrap_or(false)) {
                Ok(_) => ok(st),
                Err((c, m)) => fail(st, c, m),
            }
        }
        ("GET", "/api/roots") => send_json(st, 200, &roots()),
        ("GET", "/api/files") => match list_dir(req.q("path")) {
            Ok(j) => send_json(st, 200, &j),
            Err((c, m)) => fail(st, c, m),
        },
        ("GET", "/api/file") => match allowed(req.q("path")) {
            Some(f) if f.is_file() => {
                if fs::metadata(&f).map(|m| m.len()).unwrap_or(0) > MAX_FILE {
                    return fail(st, 413, "File is too large to open here");
                }
                match fs::read(&f) {
                    Ok(bytes) => send(st, 200, mime(&f), &bytes),
                    Err(_) => fail(st, 500, "Could not read the file"),
                }
            }
            _ => fail(st, 404, "File not found"),
        },
        ("PUT", "/api/file") => match write_file(req.q("path"), &req.body) {
            Ok(_) => ok(st),
            Err((c, m)) => fail(st, c, m),
        },
        ("GET", "/api/store") => send(st, 200, "application/json", &load_store()),
        ("PUT", "/api/store") => match save_store(&req.body) {
            Ok(_) => ok(st),
            Err((c, m)) => fail(st, c, m),
        },
        ("POST", "/api/power") | ("POST", "/api/poweroff") | ("POST", "/api/reboot") => {
            let action = match req.path.as_str() {
                "/api/poweroff" => "poweroff",
                "/api/reboot" => "reboot",
                _ => b.get("action").and_then(J::as_str).unwrap_or(""),
            };
            if !["poweroff", "reboot", "suspend"].contains(&action) {
                return fail(st, 400, "Unknown power action");
            }
            send(st, 204, "text/plain", b"");
            let _ = Command::new("systemctl").arg(action).spawn();
        }
        _ => fail(st, 404, "No such API"),
    }
}

fn static_file(st: &mut TcpStream, path: &str) {
    let rel = path.trim_start_matches('/');
    let root = fs::canonicalize(std::env::var("HALOD_ROOT").unwrap_or_else(|_| WEB_ROOT.into())).unwrap_or_else(|_| WEB_ROOT.into());
    let want = root.join(if rel.is_empty() { "index.html" } else { rel });
    match fs::canonicalize(&want) {
        Ok(f) if f.starts_with(&root) && f.is_file() => match fs::read(&f) {
            Ok(b) => send(st, 200, mime(&f), &b),
            Err(_) => fail(st, 500, "read failed"),
        },
        _ => fail(st, 404, "not found"),
    }
}

fn handle(mut st: TcpStream) {
    let req = match read_req(&st) {
        Some(r) => r,
        None => return fail(&mut st, 400, "Bad request"),
    };
    // Only the Halo page itself may talk to halod: no other hostnames (DNS rebinding),
    // no cross-site requests, and changes need a custom header that other sites cannot send.
    let host = req.header("host").unwrap_or("");
    if !(host.starts_with("127.0.0.1:") || host.starts_with("localhost:")) {
        return fail(&mut st, 403, "Wrong host");
    }
    if let Some(site) = req.header("sec-fetch-site") {
        if site != "same-origin" && site != "none" {
            return fail(&mut st, 403, "Cross-site request refused");
        }
    }
    if req.path.starts_with("/api/") {
        if req.method != "GET" && req.header("x-halo") != Some("1") {
            return fail(&mut st, 403, "Missing X-Halo header");
        }
        api(&mut st, &req);
    } else if req.method == "GET" {
        static_file(&mut st, &req.path);
    } else {
        fail(&mut st, 405, "Method not allowed");
    }
}

fn main() {
    let addr = std::env::var("HALOD_ADDR").unwrap_or_else(|_| "127.0.0.1:7777".into());
    thread::spawn(|| {
        mount_data();
        restore_accounts();
    });
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("halod: cannot listen on {}: {}", addr, e);
        std::process::exit(1)
    });
    eprintln!("halod: serving Halo on http://{}", addr);
    for conn in listener.incoming().flatten() {
        thread::spawn(move || handle(conn));
    }
}
