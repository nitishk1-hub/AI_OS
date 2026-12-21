//! aivond face — the AI's visual presence.
//!
//! Serves a Jarvis-style living interface from the OS itself:
//!   GET  /          the face UI (canvas orb + status, app panels hidden)
//!   GET  /events    SSE stream of live OS/agent state events
//!   POST /chat      one agent turn (tools + brain); streams events
//!   POST /ask       one-shot raw generation (no tools)
//!
//! Display policy (face-first):
//!   The face is ALWAYS the interface. App UI only appears when an
//!   {"type":"app.ui", ...} event arrives — apps/growth organs emit it
//!   when they genuinely need to show something. Everything else is
//!   spoken by the face (status + answers).

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use serde_json::json;

use crate::{run_chat_for_face, Os};

// ------------------------------------------------------------ event registry

fn registry() -> &'static Mutex<Vec<Sender<String>>> {
    static REG: OnceLock<Mutex<Vec<Sender<String>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Vec::new()))
}

fn subscribe() -> Receiver<String> {
    let (tx, rx) = channel();
    registry().lock().unwrap().push(tx);
    rx
}

/// Fire an event at all connected faces. No-op when no face is connected.
pub fn emit(event: serde_json::Value) {
    let line = event.to_string();
    if let Ok(mut regs) = registry().lock() {
        regs.retain(|tx| tx.send(line.clone()).is_ok());
    }
}

pub fn emit_state(state: &str, detail: &str) {
    emit(json!({"type": "state", "state": state, "detail": detail}));
}

pub fn emit_answer(text: &str) {
    emit(json!({"type": "answer", "text": text}));
}

// ------------------------------------------------------------ tiny http server

fn read_request(stream: &TcpStream) -> Option<(String, String, Vec<u8>)> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let mut parts = request_line.trim().split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let t = line.trim();
        if t.is_empty() {
            break;
        }
        if let Some(v) = t.strip_prefix("Content-Length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        use std::io::Read;
        if reader.read_exact(&mut body).is_err() {
            return None;
        }
    }
    Some((method, path, body))
}

fn respond(stream: &mut TcpStream, code: &str, ctype: &str, body: &[u8]) {
    let _ = write!(
        stream,
        "HTTP/1.1 {} OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        code,
        ctype,
        body.len()
    );
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

/// One connection per thread: a long-lived SSE stream must never block
/// the accept loop or other requests (this once deadlocked the whole face).
fn handle_conn(mut stream: TcpStream, os: std::sync::Arc<Mutex<Os>>) {
    let req = match read_request(&mut stream) {
        Some(r) => r,
        None => return,
    };
    let (method, path, body) = req;

    match (method.as_str(), path.as_str()) {
        ("GET", "/") | ("GET", "/index.html") => {
            respond(&mut stream, "200", "text/html; charset=utf-8", UI_HTML.as_bytes());
        }
        ("GET", "/events") => {
            // SSE: stream events until the client disconnects.
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n"
            );
            let _ = stream.flush();
            let rx = subscribe();
            loop {
                match rx.recv() {
                    Ok(event) => {
                        if write!(stream, "data: {}\n\n", event).is_err() || stream.flush().is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        ("POST", "/chat") => {
            let prompt = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("prompt").and_then(|p| p.as_str()).map(String::from))
                .unwrap_or_default();
            let resp = {
                let mut os = os.lock().unwrap_or_else(|e| e.into_inner());
                match run_chat_for_face(&mut os, &prompt) {
                    Ok(answer) => json!({"ok": true, "answer": answer}),
                    Err(e) => {
                        emit_state("alert", &e);
                        json!({"ok": false, "error": e})
                    }
                }
            };
            respond(&mut stream, "200", "application/json", resp.to_string().as_bytes());
        }
        ("POST", "/ask") => {
            let prompt = serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| v.get("prompt").and_then(|p| p.as_str()).map(String::from))
                .unwrap_or_default();
            emit_state("thinking", "generating");
            let resp = {
                let os = os.lock().unwrap_or_else(|e| e.into_inner());
                match os.bridge_ask(&prompt) {
                    Ok(out) => {
                        emit_answer(&out);
                        emit_state("speak", "done");
                        emit_state("idle", "");
                        json!({"ok": true, "answer": out})
                    }
                    Err(e) => {
                        emit_state("alert", &e);
                        json!({"ok": false, "error": e})
                    }
                }
            };
            respond(&mut stream, "200", "application/json", resp.to_string().as_bytes());
        }
        _ => {
            respond(&mut stream, "404", "text/plain", b"not found");
        }
    }
}

pub fn serve(os: Os, bind: String) -> Result<(), String> {
    let listener = TcpListener::bind(&bind).map_err(|e| format!("face bind {}: {}", bind, e))?;
    eprintln!("aivond: face UI on http://{}/ (face-first display; app panels only on app.ui events)", bind);
    emit_state("idle", "face online");

    let os = std::sync::Arc::new(Mutex::new(os));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        stream.set_nodelay(true).ok();
        let os2 = std::sync::Arc::clone(&os);
        std::thread::spawn(move || handle_conn(stream, os2));
    }
    Ok(())
}

// ------------------------------------------------------------ the face UI

const UI_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>AivonOS — face</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>
  :root { --bg:#04070d; --fg:#9fdcff; }
  * { margin:0; padding:0; box-sizing:border-box; }
  html,body { height:100%; background:var(--bg); overflow:hidden;
    font-family:"Segoe UI",system-ui,sans-serif; color:var(--fg); }
  #face { position:fixed; inset:0; }
  #status { position:fixed; top:28px; width:100%; text-align:center;
    letter-spacing:.35em; font-size:13px; text-transform:uppercase;
    opacity:.75; pointer-events:none; }
  #answer { position:fixed; left:50%; bottom:110px; transform:translateX(-50%);
    width:min(720px,86vw); text-align:center; font-size:19px; line-height:1.55;
    color:#eaffff; text-shadow:0 0 18px rgba(80,220,255,.35);
    min-height:1.5em; pointer-events:none; white-space:pre-wrap; }
  #inputbar { position:fixed; bottom:26px; left:50%; transform:translateX(-50%);
    width:min(640px,88vw); display:flex; gap:10px; }
  #inputbar input { flex:1; background:rgba(10,25,40,.75); border:1px solid rgba(90,200,255,.35);
    border-radius:24px; padding:12px 20px; color:#dff6ff; font-size:16px; outline:none; }
  #inputbar input:focus { border-color:rgba(120,230,255,.8); box-shadow:0 0 14px rgba(80,200,255,.25); }
  #inputbar button { background:rgba(20,60,90,.8); color:#bfefff; border:1px solid rgba(90,200,255,.4);
    border-radius:24px; padding:0 22px; font-size:15px; cursor:pointer; }
  #inputbar button:hover { background:rgba(40,100,140,.9); }
  /* App panel: hidden by default. FACE-FIRST POLICY: only app.ui events open it. */
  #panel { position:fixed; top:0; right:0; height:100%; width:min(460px,92vw);
    background:rgba(6,14,24,.92); border-left:1px solid rgba(90,200,255,.3);
    transform:translateX(105%); transition:transform .35s ease; padding:22px;
    overflow-y:auto; backdrop-filter:blur(6px); }
  #panel.open { transform:translateX(0); }
  #panel h2 { font-size:14px; letter-spacing:.25em; text-transform:uppercase;
    color:#7fe7ff; margin-bottom:14px; }
  #panel pre { font-size:13px; line-height:1.5; color:#cfeeff; white-space:pre-wrap;
    word-break:break-word; }
  #panel .close { position:absolute; top:14px; right:16px; cursor:pointer;
    color:#7fe7ff; font-size:20px; background:none; border:none; }
  #badge { position:fixed; top:26px; right:22px; font-size:11px; letter-spacing:.2em;
    opacity:.45; text-transform:uppercase; pointer-events:none; }
</style>
</head>
<body>
<canvas id="face"></canvas>
<div id="status">initializing</div>
<div id="badge">voice-first · keyboard fallback · apps appear only when needed</div>
<div id="answer"></div>
<div id="inputbar">
  <input id="prompt" placeholder="Speak or type to AivonOS…" autocomplete="off">
  <button id="mic" title="voice input" onclick="toggleMic()">🎙</button>
  <button id="tts" title="voice output" onclick="toggleTts()">🔊</button>
  <button onclick="send()">Send</button>
</div>
<div id="panel">
  <button class="close" onclick="closePanel()">✕</button>
  <h2 id="panelTitle">app</h2>
  <pre id="panelBody"></pre>
</div>
<script>
// ---------------------------------------------------------------- face engine
const cv = document.getElementById('face'), ctx = cv.getContext('2d');
let W, H, CX, CY, R;
function resize(){ W=cv.width=innerWidth; H=cv.height=innerHeight; CX=W/2; CY=H/2-30; R=Math.min(W,H)*0.16; }
addEventListener('resize', resize); resize();

const COLORS = {
  idle:     [ 80,200,255],
  thinking: [150,110,255],
  tool:     [255,180, 70],
  speak:    [ 80,255,190],
  alert:    [255, 80,110],
};
let state = 'idle', stateT = 0, energy = 0.25, ringBoost = 0;

const P = []; // orbit particles
for (let i=0;i<140;i++) P.push({
  a: Math.random()*Math.PI*2,
  r: 0.55+Math.random()*0.75,
  s: 0.15+Math.random()*0.5,
  z: Math.random()*Math.PI*2,
  size: 0.6+Math.random()*1.8,
});

function lerp(a,b,t){ return a+(b-a)*t; }
function col(t, alpha){ const c=COLORS[t]||COLORS.idle; return `rgba(${c[0]},${c[1]},${c[2]},${alpha})`; }

let curCol=[80,200,255], tgtCol=[80,200,255];

function frame(t){
  requestAnimationFrame(frame);
  ctx.clearRect(0,0,W,H);
  // ease colors + energy toward state
  tgtCol = COLORS[state] || COLORS.idle;
  for(let i=0;i<3;i++) curCol[i]=lerp(curCol[i],tgtCol[i],0.06);
  const tgtE = state==='thinking'?0.9 : state==='tool'?0.75 : state==='alert'?1.0 : state==='speak'?0.6 : 0.25;
  energy = lerp(energy, tgtE, 0.05);
  ringBoost = lerp(ringBoost, (state==='tool'||state==='alert')?1:0, 0.08);

  const breathe = 1 + 0.05*Math.sin(t/900) + energy*0.08*Math.sin(t/210);
  const rr = R*breathe;

  // core glow
  let g = ctx.createRadialGradient(CX,CY,0,CX,CY,rr*2.6);
  g.addColorStop(0, `rgba(${curCol[0]|0},${curCol[1]|0},${curCol[2]|0},${0.30+energy*0.30})`);
  g.addColorStop(0.4,`rgba(${curCol[0]|0},${curCol[1]|0},${curCol[2]|0},0.10)`);
  g.addColorStop(1, 'rgba(0,0,0,0)');
  ctx.fillStyle=g; ctx.fillRect(0,0,W,H);

  // inner orb
  g = ctx.createRadialGradient(CX-rr*0.25,CY-rr*0.3,rr*0.1,CX,CY,rr);
  g.addColorStop(0, `rgba(255,255,255,${0.75+energy*0.2})`);
  g.addColorStop(0.35,`rgba(${curCol[0]|0},${curCol[1]|0},${curCol[2]|0},0.85)`);
  g.addColorStop(1, `rgba(${curCol[0]*0.2|0},${curCol[1]*0.2|0},${curCol[2]*0.3|0},0.9)`);
  ctx.beginPath(); ctx.arc(CX,CY,rr,0,7); ctx.fillStyle=g; ctx.fill();

  // HUD rings
  ctx.save(); ctx.translate(CX,CY);
  for(let k=0;k<2;k++){
    ctx.save();
    ctx.rotate(t/(k?2600:1900)*(k?-1:1));
    ctx.scale(1, 0.32+k*0.18);
    ctx.beginPath(); ctx.arc(0,0,rr*(1.35+k*0.28)+ringBoost*8*Math.sin(t/120),0,7);
    ctx.strokeStyle=col(state,0.20+energy*0.25); ctx.lineWidth=1.2; ctx.stroke();
    ctx.restore();
  }
  ctx.restore();

  // particles
  for(const p of P){
    p.a += p.s*0.0016*(0.5+energy*2.2);
    p.z += 0.01+energy*0.03;
    const wob = Math.sin(p.z)*0.06;
    const pr = rr*p.r*(1+wob) - (state==='thinking'? rr*0.18*energy : 0);
    const x = CX+Math.cos(p.a)*pr, y = CY+Math.sin(p.a)*pr*0.94;
    ctx.beginPath(); ctx.arc(x,y,p.size*(0.7+energy),0,7);
    ctx.fillStyle=col(state, 0.25+energy*0.55); ctx.fill();
  }

  // tool/activity ripple rings
  if(ringBoost>0.05){
    const rp = (t/700)%1;
    ctx.beginPath(); ctx.arc(CX,CY,rr*(1+rp*1.6),0,7);
    ctx.strokeStyle=`rgba(${curCol[0]|0},${curCol[1]|0},${curCol[2]|0},${(1-rp)*0.5*ringBoost})`;
    ctx.lineWidth=2; ctx.stroke();
  }
}
requestAnimationFrame(frame);

// ---------------------------------------------------------------- events (SSE)
const statusEl=document.getElementById('status'), answerEl=document.getElementById('answer');
const LABELS={idle:'idle · listening',thinking:'thinking',tool:'acting',speak:'speaking',alert:'attention'};

function setState(s, detail){
  if(!COLORS[s]) return;
  state=s;
  statusEl.textContent = LABELS[s] + (detail? ' — '+String(detail).slice(0,80):'');
}

let typeTimer=null;
function typewrite(text){
  clearInterval(typeTimer); answerEl.textContent='';
  let i=0;
  typeTimer=setInterval(()=>{
    answerEl.textContent = text.slice(0, ++i);
    if(i>=text.length) clearInterval(typeTimer);
  }, 14);
}

// App panel — FACE-FIRST: only opened by explicit app.ui events.
function openPanel(title, body){
  document.getElementById('panelTitle').textContent = title;
  document.getElementById('panelBody').textContent =
    typeof body==='string'? body : JSON.stringify(body,null,2);
  document.getElementById('panel').classList.add('open');
}
function closePanel(){ document.getElementById('panel').classList.remove('open'); }
addEventListener('keydown', e=>{ if(e.key==='Escape') closePanel(); });

const es = new EventSource('/events');
es.onmessage = (ev)=>{
  const m = JSON.parse(ev.data);
  if(m.type==='state') setState(m.state, m.detail);
  else if(m.type==='answer'){ typewrite(m.text); speak(m.text); }
  else if(m.type==='app.ui') openPanel(m.app||'app', m.payload ?? m);
};
es.onerror = ()=>{ statusEl.textContent='reconnecting…'; };

// ---------------------------------------------------------------- voice-first I/O
// Voice is the primary channel (the OS's input exception); keyboard/mouse
// are the rare fallback. Browser-native Web Speech API — nothing leaves
// the machine unless the browser's own speech service is used.
let ttsOn = true;
function toggleTts(){
  ttsOn = !ttsOn;
  document.getElementById('tts').style.opacity = ttsOn ? 1 : 0.35;
  if(!ttsOn) speechSynthesis.cancel();
}
function speak(text){
  if(!ttsOn || !('speechSynthesis' in window)) return;
  const u = new SpeechSynthesisUtterance(String(text).slice(0,600));
  u.rate = 1.02; u.pitch = 1.0;
  speechSynthesis.speak(u);
}
let recog=null, micOn=false;
function toggleMic(){
  const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
  if(!SR){ setState('alert','voice input not supported in this browser'); return; }
  if(micOn){ micOn=false; if(recog) recog.stop(); return; }
  recog = new SR();
  recog.lang = navigator.language || 'en-US';
  recog.interimResults = false; recog.maxAlternatives = 1;
  recog.onresult = (e)=>{ const t=e.results[0][0].transcript; input.value=t; send(); };
  recog.onend = ()=>{ micOn=false; document.getElementById('mic').style.opacity=1; };
  recog.onerror = ()=>{ micOn=false; document.getElementById('mic').style.opacity=1; };
  micOn=true;
  document.getElementById('mic').style.opacity=0.5;
  setState('idle','listening…');
  recog.start();
}
document.getElementById('tts').style.opacity = 1;

// ---------------------------------------------------------------- input
const input=document.getElementById('prompt');
async function send(){
  const prompt=input.value.trim(); if(!prompt) return;
  input.value='';
  setState('thinking','agent turn');
  answerEl.textContent='';
  try{
    const r = await fetch('/chat',{method:'POST',headers:{'Content-Type':'application/json'},
      body:JSON.stringify({prompt})});
    const j = await r.json();
    // The SSE answer event normally drives display+speech; only fall back
    // here when the stream is down (avoids double-speech otherwise).
    if(!j.ok){ setState('alert', j.error||'failed'); }
    else if(es.readyState !== 1){ typewrite(j.answer); speak(j.answer); }
  }catch(e){ setState('alert', String(e)); }
}
input.addEventListener('keydown', e=>{ if(e.key==='Enter') send(); });
input.focus();
</script>
</body>
</html>
"#;