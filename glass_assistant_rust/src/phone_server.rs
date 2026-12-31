use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

pub fn phone_log_path() -> PathBuf {
    let dir = std::env::temp_dir().join("glass_assistant_rust_agy");
    let _ = fs::create_dir_all(&dir);
    dir.join("phone_server.log")
}

pub fn log_phone_event(line: &str) {
    let p = phone_log_path();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let now = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "[{now}] {line}");
    }
}

#[derive(Clone, Debug)]
pub struct PhoneStatusSnapshot {
    pub mode: String,
    pub last_reply: String,
    pub pilot_prompt: Option<String>,
}

pub enum PhoneAction {
    RunCommand(String),
    PilotDecision(bool),
    ToggleOrbWrap,
    StopImmediate,
}

pub struct PhoneAuthState {
    pub url: String,
    pub all_urls: Vec<String>,
    pub bind_port: u16,
    pub pairing_code: String,
    pub code_expires_at: Instant,
    pub paired_token: String,
    pub failed_attempts: VecDeque<Instant>,
    pub locked_until: Option<Instant>,
    pub show_pair_card: bool,
}

pub struct PhoneServerHandle {
    stop_flag: Arc<AtomicBool>,
    pub auth: Arc<Mutex<PhoneAuthState>>,
    join: Option<thread::JoinHandle<()>>,
}

impl PhoneServerHandle {
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for PhoneServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn rand_u64() -> u64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1234567);
    let mut x = t ^ 0x9E37_79B9_7F4A_7C15;
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

pub fn generate_6_digit_code() -> String {
    let n = (rand_u64() % 900_000) + 100_000;
    format!("{n:06}")
}

fn generate_token() -> String {
    let a = rand_u64();
    let b = rand_u64().wrapping_add(0x517cc1b727220a95);
    format!("{a:016x}{b:016x}")
}

pub fn detect_lan_ipv4() -> Ipv4Addr {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("192.168.0.1:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    if !v4.is_loopback() && !v4.is_unspecified() && !v4.is_link_local() {
                        return v4;
                    }
                }
            }
        }
    }
    Ipv4Addr::LOCALHOST
}

pub fn detect_lan_candidates() -> Vec<(String, String)> {
    let ps = "Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -ne '127.0.0.1' -and $_.IPAddress -notlike '169.254.*' } | ForEach-Object { \"$($_.InterfaceAlias)|$($_.IPAddress)\" }";
    let mut out_list = Vec::new();
    if let Ok(out) = Command::new("powershell")
        .args(["-NoProfile", "-Command", ps])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some((iface, ip)) = line.trim().split_once('|') {
                    let low = iface.to_lowercase();
                    if low.contains("vmware")
                        || low.contains("virtual")
                        || low.contains("vethernet")
                        || low.contains("hyper-v")
                        || low.contains("vpn")
                        || low.contains("tailscale")
                        || low.contains("zerotier")
                        || low.contains("loopback")
                    {
                        continue;
                    }
                    if let Ok(v4) = ip.parse::<Ipv4Addr>() {
                        if is_lan_peer(IpAddr::V4(v4)) {
                            out_list.push((iface.to_string(), ip.to_string()));
                        }
                    }
                }
            }
        }
    }
    out_list.sort_by_key(|(iface, _)| {
        let l = iface.to_lowercase();
        if l.contains("wi-fi") || l.contains("wifi") || l.contains("wlan") {
            0
        } else if l.contains("ethernet") {
            1
        } else {
            2
        }
    });
    if out_list.is_empty() {
        out_list.push(("LAN".to_string(), detect_lan_ipv4().to_string()));
    }
    out_list
}

pub fn is_lan_peer(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (o[0] == 169 && o[1] == 254)
        }
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

pub fn start_phone_server<S, A, P>(
    existing_token: String,
    preferred_port: u16,
    get_status: S,
    on_action: A,
    on_paired: P,
) -> Result<PhoneServerHandle, String>
where
    S: Fn() -> PhoneStatusSnapshot + Send + Sync + 'static,
    A: Fn(PhoneAction) + Send + Sync + 'static,
    P: Fn(String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind(("0.0.0.0", preferred_port))
        .or_else(|_| TcpListener::bind(("0.0.0.0", 0)))
        .map_err(|e| format!("Could not bind phone companion server: {e}"))?;
    let _ = listener.set_nonblocking(true);
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr error: {e}"))?
        .port();
    let candidates = detect_lan_candidates();
    let all_urls: Vec<String> = candidates
        .iter()
        .map(|(_, ip)| format!("http://{ip}:{port}"))
        .collect();
    let url = all_urls
        .first()
        .cloned()
        .unwrap_or_else(|| format!("http://{}:{port}", detect_lan_ipv4()));
    log_phone_event(&format!(
        "server_listening bind=0.0.0.0:{port} primary_url={url} candidates={}",
        all_urls.join(",")
    ));
    let code = generate_6_digit_code();
    let show_pair = existing_token.is_empty();
    let auth = Arc::new(Mutex::new(PhoneAuthState {
        url,
        all_urls,
        bind_port: port,
        pairing_code: code,
        code_expires_at: Instant::now() + Duration::from_secs(300),
        paired_token: existing_token,
        failed_attempts: VecDeque::new(),
        locked_until: None,
        show_pair_card: show_pair,
    }));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let sf = Arc::clone(&stop_flag);
    let auth_cl = Arc::clone(&auth);
    let get_status = Arc::new(get_status);
    let on_action = Arc::new(on_action);
    let on_paired = Arc::new(on_paired);

    let join = thread::spawn(move || {
        while !sf.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, addr)) => {
                    let _ = stream.set_nonblocking(false);
                    if !is_lan_peer(addr.ip()) {
                        log_phone_event(&format!("rejected_non_lan peer={}", addr.ip()));
                        drop(stream);
                        continue;
                    }
                    let peer_ip = addr.ip().to_string();
                    let a = Arc::clone(&auth_cl);
                    let gs = Arc::clone(&get_status);
                    let oa = Arc::clone(&on_action);
                    let op = Arc::clone(&on_paired);
                    thread::spawn(move || handle_client(stream, &peer_ip, &a, &*gs, &*oa, &*op));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(60));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(120));
                }
            }
        }
    });

    Ok(PhoneServerHandle {
        stop_flag,
        auth,
        join: Some(join),
    })
}

fn send_http(stream: &mut TcpStream, status: &str, ctype: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_client(
    mut stream: TcpStream,
    peer_ip: &str,
    auth: &Arc<Mutex<PhoneAuthState>>,
    get_status: &dyn Fn() -> PhoneStatusSnapshot,
    on_action: &dyn Fn(PhoneAction),
    on_paired: &dyn Fn(String),
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let mut hdr_end: Option<usize> = None;
    let mut target_len: Option<usize> = None;
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if hdr_end.is_none() {
                    if buf.first() == Some(&0x16) {
                        log_phone_event(&format!(
                            "tls_client_hello_rejected peer={peer_ip} (Safari HTTPS upgrade; use plain http:// or scan QR)"
                        ));
                        return;
                    }
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        hdr_end = Some(pos + 4);
                        let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                        let cl = hdr_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0)
                            .min(65536);
                        target_len = Some(pos + 4 + cl);
                    }
                }
                if let Some(tl) = target_len {
                    if buf.len() >= tl {
                        break;
                    }
                }
                if buf.len() >= 65536 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if buf.is_empty() {
        return;
    }
    if buf[0] == 0x16 {
        log_phone_event(&format!(
            "tls_client_hello_rejected peer={peer_ip} (Safari HTTPS upgrade; use plain http:// or scan QR)"
        ));
        return;
    }
    let req = String::from_utf8_lossy(&buf);
    let mut lines = req.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/");

    let mut token_hdr = String::new();
    let mut ua_hdr = String::new();
    let mut content_len: usize = 0;
    for line in &mut lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            if kl == "x-glass-token" {
                token_hdr = vt.to_string();
            } else if kl == "user-agent" {
                ua_hdr = vt.chars().take(60).collect();
            } else if kl == "content-length" {
                content_len = vt.parse().unwrap_or(0);
            }
        }
    }
    log_phone_event(&format!("req peer={peer_ip} {method} {path} ua=\"{ua_hdr}\""));
    let body_raw = req
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or("");
    let body = if content_len > 0 && body_raw.len() > content_len {
        &body_raw[..content_len]
    } else {
        body_raw
    };

    if method == "GET" && (path == "/" || path == "/pair") {
        send_http(&mut stream, "200 OK", "text/html; charset=utf-8", PHONE_HTML);
        return;
    }

    if method == "POST" && path == "/pair" {
        let code_in = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["code"].as_str().map(|s| s.trim().to_string()))
            .unwrap_or_default();
        let mut g = auth.lock().unwrap();
        let now = Instant::now();
        if let Some(lu) = g.locked_until {
            if now < lu {
                send_http(&mut stream, "429 Too Many Requests", "application/json", r#"{"ok":false,"error":"Too many wrong codes. Wait 60s."}"#);
                return;
            }
            g.locked_until = None;
        }
        if now > g.code_expires_at {
            send_http(&mut stream, "401 Unauthorized", "application/json", r#"{"ok":false,"error":"Pairing code expired."}"#);
            return;
        }
        if code_in.len() != 6 || code_in != g.pairing_code {
            g.failed_attempts.push_back(now);
            while let Some(&front) = g.failed_attempts.front() {
                if now.duration_since(front) > Duration::from_secs(60) {
                    g.failed_attempts.pop_front();
                } else {
                    break;
                }
            }
            if g.failed_attempts.len() >= 5 {
                g.locked_until = Some(now + Duration::from_secs(60));
            }
            send_http(&mut stream, "401 Unauthorized", "application/json", r#"{"ok":false,"error":"Invalid pairing code."}"#);
            return;
        }
        let tok = generate_token();
        g.paired_token = tok.clone();
        g.show_pair_card = false;
        g.failed_attempts.clear();
        drop(g);
        on_paired(tok.clone());
        let resp = serde_json::json!({ "ok": true, "token": tok }).to_string();
        send_http(&mut stream, "200 OK", "application/json", &resp);
        return;
    }

    // All remaining endpoints require valid paired token
    let authed = {
        let g = auth.lock().unwrap();
        !g.paired_token.is_empty() && token_hdr == g.paired_token
    };
    if !authed {
        send_http(&mut stream, "401 Unauthorized", "application/json", r#"{"ok":false,"error":"Not paired"}"#);
        return;
    }

    match (method, path) {
        ("GET", "/status") => {
            let st = get_status();
            let resp = serde_json::json!({
                "ok": true,
                "mode": st.mode,
                "last_reply": st.last_reply,
                "pilot_prompt": st.pilot_prompt,
            })
            .to_string();
            send_http(&mut stream, "200 OK", "application/json", &resp);
        }
        ("POST", "/cmd") => {
            let cmd = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v["text"].as_str().map(|s| s.trim().to_string()))
                .unwrap_or_default();
            if cmd.is_empty() {
                send_http(&mut stream, "400 Bad Request", "application/json", r#"{"ok":false,"error":"Empty command"}"#);
                return;
            }
            on_action(PhoneAction::RunCommand(cmd));
            send_http(&mut stream, "200 OK", "application/json", r#"{"ok":true}"#);
        }
        ("POST", "/pilot") => {
            let yes = serde_json::from_str::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v["yes"].as_bool());
            if let Some(y) = yes {
                on_action(PhoneAction::PilotDecision(y));
                send_http(&mut stream, "200 OK", "application/json", r#"{"ok":true}"#);
            } else {
                send_http(&mut stream, "400 Bad Request", "application/json", r#"{"ok":false}"#);
            }
        }
        ("POST", "/toggle") => {
            on_action(PhoneAction::ToggleOrbWrap);
            send_http(&mut stream, "200 OK", "application/json", r#"{"ok":true}"#);
        }
        ("POST", "/stop") => {
            on_action(PhoneAction::StopImmediate);
            send_http(&mut stream, "200 OK", "application/json", r#"{"ok":true}"#);
        }
        _ => send_http(&mut stream, "404 Not Found", "application/json", r#"{"ok":false}"#),
    }
}

const PHONE_HTML: &str = r#"<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,maximum-scale=1">
<title>Glass Companion</title>
<style>
*{box-sizing:border-box}
body{margin:0;background:#0d0b08;color:#faf5e8;font-family:-apple-system,Segoe UI,sans-serif;display:flex;justify-content:center;min-height:100vh}
.wrap{width:100%;max-width:440px;padding:18px 16px 28px}
.hdr{display:flex;align-items:center;justify-content:space-between;margin-bottom:14px}
.brand{display:flex;align-items:center;gap:10px;font-weight:700;color:#ffe084;letter-spacing:.4px}
.orb{width:14px;height:14px;border-radius:50%;background:radial-gradient(circle,#fff4c2,#f5b82e);box-shadow:0 0 12px #f5b82e}
.badge{font-size:12px;padding:4px 10px;border-radius:999px;border:1px solid rgba(245,184,46,.35);color:#ffe084;background:rgba(245,184,46,.08)}
.card{background:rgba(255,248,230,.04);border:1px solid rgba(245,184,46,.28);border-radius:14px;padding:14px;margin-bottom:12px}
.reply{font-size:14px;line-height:1.45;color:#efe8d6;min-height:38px;white-space:pre-wrap}
.row{display:flex;gap:8px}
input{flex:1;background:#16120c;border:1px solid rgba(245,184,46,.35);border-radius:10px;padding:12px;color:#fff;font-size:16px;outline:none}
button{background:rgba(245,184,46,.16);border:1px solid rgba(245,184,46,.45);color:#ffe084;border-radius:10px;padding:11px 14px;font-size:14px;font-weight:600;cursor:pointer}
button:active{transform:scale(.97);background:rgba(245,184,46,.3)}
.grid{display:grid;grid-template-columns:repeat(2,1fr);gap:8px;margin-top:10px}
.stop{border-color:rgba(255,107,92,.55);color:#ffb4aa;background:rgba(255,107,92,.12)}
.pilot{border-color:rgba(255,215,102,.8);background:rgba(245,184,46,.12)}
.err{color:#ff9e92;font-size:13px;margin-top:8px}
.hide{display:none}
</style></head><body><div class="wrap">
<div class="hdr"><div class="brand"><div class="orb"></div><span>GLASS</span></div><span id="mode" class="badge">idle</span></div>
<div id="pairBox" class="card">
  <div style="font-size:14px;color:#ffe084;margin-bottom:8px">Enter 6-digit pairing code shown on PC</div>
  <div class="row"><input id="code" inputmode="numeric" maxlength="6" placeholder="123456"><button onclick="doPair()">Pair</button></div>
  <div id="pairErr" class="err"></div>
</div>
<div id="appBox" class="hide">
  <div id="pilotBox" class="card pilot hide">
    <div style="font-size:12px;color:#ffe084;margin-bottom:4px">PILOT SAFETY · CONFIRM ACTION</div>
    <div id="pilotText" style="font-size:15px;margin-bottom:10px"></div>
    <div class="row"><button style="flex:1" onclick="pilotAns(true)">Yes</button><button class="stop" style="flex:1" onclick="pilotAns(false)">No</button></div>
  </div>
  <div class="card"><div id="reply" class="reply">Ready.</div></div>
  <div class="card">
    <div class="row"><input id="cmd" placeholder="Ask Glass or send a command..." onkeydown="if(event.key==='Enter')sendCmd()"><button onclick="sendCmd()">Send</button></div>
    <div class="grid">
      <button onclick="q('pause')">Play / Pause</button>
      <button onclick="q('volume down')">Vol -</button>
      <button onclick="q('volume up')">Vol +</button>
      <button onclick="q('whats the weather')">Weather</button>
      <button onclick="q('show me todays news')">News</button>
      <button onclick="q('any new email')">Email</button>
      <button onclick="q('set a 5 minute timer')">Timer</button>
      <button onclick="tog()">Orb / Wrap</button>
      <button class="stop" style="grid-column:span 2" onclick="stp()">Stop</button>
    </div>
  </div>
</div></div>
<script>
let tok=localStorage.getItem('glass_tok')||'';
function showApp(){pairBox.classList.add('hide');appBox.classList.remove('hide');poll();}
function showPair(){tok='';localStorage.removeItem('glass_tok');appBox.classList.add('hide');pairBox.classList.remove('hide');}
async function doPair(){
  pairErr.textContent='';
  const r=await fetch('/pair',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({code:code.value.trim()})});
  const j=await r.json().catch(()=>({}));
  if(r.ok&&j.token){tok=j.token;localStorage.setItem('glass_tok',tok);showApp();}
  else{pairErr.textContent=j.error||'Pairing failed';}
}
async function api(p,b){
  const r=await fetch(p,{method:b?'POST':'GET',headers:{'X-Glass-Token':tok,'Content-Type':'application/json'},body:b?JSON.stringify(b):undefined});
  if(r.status===401){showPair();return null;}
  return r.json().catch(()=>null);
}
async function poll(){
  if(!tok)return;
  const j=await api('/status');
  if(j&&j.ok){
    mode.textContent=j.mode||'idle';
    if(j.last_reply)reply.textContent=j.last_reply;
    if(j.pilot_prompt){pilotText.textContent='About to '+j.pilot_prompt;pilotBox.classList.remove('hide');}
    else{pilotBox.classList.add('hide');}
  }
  setTimeout(poll,1200);
}
function sendCmd(){const t=cmd.value.trim();if(!t)return;cmd.value='';api('/cmd',{text:t});}
function q(t){api('/cmd',{text:t});}
function pilotAns(y){api('/pilot',{yes:y});}
function tog(){api('/toggle',{});}
function stp(){api('/stop',{});}
const qp=new URLSearchParams(location.search).get('code');
if(qp&&/^\d{6}$/.test(qp)){code.value=qp;doPair();}
else if(tok){showApp();}
</script></body></html>"#;

/// Minimal QR Code Version 4-L (33x33, up to 78 bytes) encoder for local pairing URLs.
pub fn encode_qr_v4_l(text: &str) -> Option<[u8; 33 * 33]> {
    let bytes = text.as_bytes();
    if bytes.len() > 78 {
        return None;
    }
    const N: usize = 33;
    const DATA_CW: usize = 80;
    const EC_CW: usize = 20;

    // 1. Build 80 data codewords (Byte mode: 0100 + 8-bit len + bytes + terminator + pad)
    let mut bits = Vec::with_capacity(DATA_CW * 8);
    let push_bits = |b: &mut Vec<u8>, val: usize, width: usize| {
        for i in (0..width).rev() {
            b.push(((val >> i) & 1) as u8);
        }
    };
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len(), 8);
    for &b in bytes {
        push_bits(&mut bits, b as usize, 8);
    }
    let rem = (DATA_CW * 8).saturating_sub(bits.len()).min(4);
    for _ in 0..rem {
        bits.push(0);
    }
    while bits.len() % 8 != 0 {
        bits.push(0);
    }
    let mut cw = Vec::with_capacity(DATA_CW + EC_CW);
    for chunk in bits.chunks_exact(8) {
        let mut v = 0u8;
        for &bit in chunk {
            v = (v << 1) | bit;
        }
        cw.push(v);
    }
    let pads = [0xECu8, 0x11u8];
    let mut pi = 0usize;
    while cw.len() < DATA_CW {
        cw.push(pads[pi & 1]);
        pi += 1;
    }

    // 2. GF(256) Reed-Solomon 20 EC codewords (poly 0x11d)
    let mut gf_exp = [0u8; 512];
    let mut gf_log = [0u8; 256];
    let mut x = 1u16;
    for i in 0..255usize {
        gf_exp[i] = x as u8;
        gf_log[x as usize] = i as u8;
        x <<= 1;
        if x & 0x100 != 0 {
            x ^= 0x11d;
        }
    }
    for i in 255..512 {
        gf_exp[i] = gf_exp[i - 255];
    }
    let gf_mul = |a: u8, b: u8| -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            gf_exp[gf_log[a as usize] as usize + gf_log[b as usize] as usize]
        }
    };
    let mut rs_poly = vec![1u8];
    for i in 0..EC_CW {
        let root = gf_exp[i];
        let mut next = vec![0u8; rs_poly.len() + 1];
        for (j, &g) in rs_poly.iter().enumerate() {
            next[j] ^= g;
            next[j + 1] ^= gf_mul(g, root);
        }
        rs_poly = next;
    }
    let mut rem_ec = vec![0u8; EC_CW];
    for &d in &cw {
        let factor = d ^ rem_ec[0];
        rem_ec.rotate_left(1);
        rem_ec[EC_CW - 1] = 0;
        for j in 0..EC_CW {
            rem_ec[j] ^= gf_mul(rs_poly[j + 1], factor);
        }
    }
    cw.extend_from_slice(&rem_ec);

    // 3. Matrix layout
    let mut mat = [0u8; N * N];
    let mut res = [false; N * N];
    let set_fn = |mat: &mut [u8], res: &mut [bool], r: i32, c: i32, v: bool| {
        if r >= 0 && r < N as i32 && c >= 0 && c < N as i32 {
            let idx = (r as usize) * N + (c as usize);
            mat[idx] = if v { 1 } else { 0 };
            res[idx] = true;
        }
    };
    for (fr, fc) in [(0i32, 0i32), (0, (N as i32) - 7), ((N as i32) - 7, 0)] {
        for dr in -1..=7 {
            for dc in -1..=7 {
                let dark = if dr < 0 || dr > 6 || dc < 0 || dc > 6 {
                    false
                } else if dr == 0 || dr == 6 || dc == 0 || dc == 6 {
                    true
                } else {
                    (2..=4).contains(&dr) && (2..=4).contains(&dc)
                };
                set_fn(&mut mat, &mut res, fr + dr, fc + dc, dark);
            }
        }
    }
    // Alignment pattern at (26, 26)
    for dr in -2..=2i32 {
        for dc in -2..=2i32 {
            let dark = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
            set_fn(&mut mat, &mut res, 26 + dr, 26 + dc, dark);
        }
    }
    // Timing patterns
    for i in 8..(N - 8) {
        let dark = i % 2 == 0;
        set_fn(&mut mat, &mut res, 6, i as i32, dark);
        set_fn(&mut mat, &mut res, i as i32, 6, dark);
    }
    // Dark module
    set_fn(&mut mat, &mut res, 25, 8, true);

    // Reserve format info slots
    for i in 0..=8 {
        if i != 6 {
            res[8 * N + i] = true;
            res[i * N + 8] = true;
        }
    }
    for i in 0..8 {
        res[8 * N + (N - 1 - i)] = true;
    }
    for i in 0..7 {
        res[(N - 1 - i) * N + 8] = true;
    }

    // 4. Zig-zag data placement with mask 0: (r + c) % 2 == 0
    let mut bit_idx = 0usize;
    let total_bits = cw.len() * 8;
    let mut col = (N as i32) - 1;
    let mut up = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..N {
            let r = if up { (N - 1 - step) as i32 } else { step as i32 };
            for dc in [0i32, -1] {
                let c = col + dc;
                let idx = (r as usize) * N + (c as usize);
                if !res[idx] {
                    let b = if bit_idx < total_bits {
                        (cw[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1
                    } else {
                        0
                    };
                    bit_idx += 1;
                    let mask = ((r + c) % 2 == 0) as u8;
                    mat[idx] = b ^ mask;
                }
            }
        }
        up = !up;
        col -= 2;
    }

    // 5. Format info for EC=L (01), mask=0 (000): 0x77C4
    let fmt: u16 = 0x77C4;
    let tl_coords: [(usize, usize); 15] = [
        (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
        (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
    ];
    for i in 0..15 {
        let bit = ((fmt >> (14 - i)) & 1) as u8;
        let (r1, c1) = tl_coords[i];
        mat[r1 * N + c1] = bit;
        if i < 8 {
            mat[8 * N + (N - 1 - i)] = bit;
        } else {
            mat[(N - 15 + i) * N + 8] = bit;
        }
    }
    Some(mat)
}
