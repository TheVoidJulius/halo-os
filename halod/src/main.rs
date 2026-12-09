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
//!   PUT  /api/file?path=                   write bytes (inside /home/halo only)
//!   GET  /api/store, PUT /api/store        Halo's saved state (a JSON object)
//!   POST /api/power        {action: poweroff|reboot|suspend}

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

const WEB_ROOT: &str = "/opt/halo";
const DATA_DIR: &str = "/var/lib/halo";
const HOME: &str = "/home/halo";
const FILE_ROOTS: &[&str] = &[HOME, "/media"];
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
    ])
}

// ---------------------------------------------------------------- files

/// Canonical path, only if it lies inside one of the allowed roots.
fn allowed(p: &str) -> Option<PathBuf> {
    let c = fs::canonicalize(p).ok()?;
    if FILE_ROOTS.iter().any(|r| c.starts_with(r)) { Some(c) } else { None }
}

fn roots() -> J {
    let mut v = vec![obj(vec![("name", s("Home")), ("path", s(HOME))])];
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
    let d = allowed(if p.is_empty() { HOME } else { p }).ok_or((403, "That folder is outside Home and drives"))?;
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
    if !parent.starts_with(HOME) {
        return Err((403, "Files can only be saved inside Home"));
    }
    let dest = parent.join(name);
    if let Ok(c) = fs::canonicalize(&dest) {
        if !c.starts_with(HOME) || c.is_dir() {
            return Err((403, "Cannot write there"));
        }
    }
    fs::write(&dest, body).map_err(|_| (500, "Could not write the file"))?;
    let _ = Command::new("chown").arg("halo:halo").arg(&dest).status();
    Ok(())
}

// ---------------------------------------------------------------- saved state

fn store_file() -> PathBuf {
    Path::new(DATA_DIR).join("store.json")
}

fn save_store(body: &[u8]) -> Result<(), (u16, &'static str)> {
    match parse(body) {
        Some(J::Obj(_)) => {}
        _ => return Err((400, "Store must be a JSON object")),
    }
    let _g = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = Path::new(DATA_DIR).join("store.json.tmp");
    fs::write(&tmp, body).and_then(|_| fs::rename(&tmp, store_file())).map_err(|_| (500, "Could not save"))
}

/// A drive or partition labelled HALODATA keeps Halo's data across reboots.
fn mount_data() {
    let _ = fs::create_dir_all(DATA_DIR);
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

// ---------------------------------------------------------------- routes

fn api(st: &mut TcpStream, req: &Req) {
    let b = req.json();
    match (req.method.as_str(), req.path.as_str()) {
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
        ("GET", "/api/store") => {
            let body = fs::read(store_file()).unwrap_or_else(|_| b"{}".to_vec());
            send(st, 200, "application/json", &body)
        }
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
    let want = Path::new(WEB_ROOT).join(if rel.is_empty() { "index.html" } else { rel });
    match fs::canonicalize(&want) {
        Ok(f) if f.starts_with(WEB_ROOT) && f.is_file() => match fs::read(&f) {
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
    thread::spawn(mount_data);
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| {
        eprintln!("halod: cannot listen on {}: {}", addr, e);
        std::process::exit(1)
    });
    eprintln!("halod: serving Halo on http://{}", addr);
    for conn in listener.incoming().flatten() {
        thread::spawn(move || handle(conn));
    }
}
