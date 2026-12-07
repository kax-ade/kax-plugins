use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cadre_protocol::generated::PluginContextRef;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};

use super::codec::{self, Message, Variant};
use cadre_plugin_studio_common::owned_child::OwnedChild;
use cadre_plugin_studio_common::{StudioError, StudioResult};

const LEASE: Duration = Duration::from_secs(10);
const LOG_CHUNK_BYTES: usize = 4096;

struct Control {
    messages: Vec<(&'static str, Vec<Variant>)>,
    done: oneshot::Sender<StudioResult<()>>,
}
struct Data {
    state: &'static str,
    error: Option<String>,
    exit_code: Option<i32>,
    context: Option<u32>,
    native: Option<String>,
    native_messages: Vec<Value>,
    logs: VecDeque<Value>,
    cursor: u64,
    last_seq: u64,
    expires: Instant,
    finished: Option<Instant>,
}

pub struct Run {
    pub id: String,
    pub context: PluginContextRef,
    pub instance: String,
    pub owner: String,
    pub root: PathBuf,
    pub generation: u64,
    project_id: String,
    scene_path: Option<String>,
    data: Mutex<Data>,
    cancel: watch::Sender<bool>,
    done: watch::Sender<bool>,
    control: mpsc::Sender<Control>,
    receiver: Mutex<Option<mpsc::Receiver<Control>>>,
}
impl Run {
    pub fn new(
        context: &PluginContextRef,
        instance: &str,
        owner: &str,
        root: &Path,
        project_id: &str,
        scene: Option<&str>,
        generation: u64,
    ) -> Arc<Self> {
        let (cancel, _) = watch::channel(false);
        let (done, _) = watch::channel(false);
        let (control, receiver) = mpsc::channel(16);
        Arc::new(Self {
            id: uuid::Uuid::new_v4().to_string(),
            context: context.clone(),
            instance: instance.into(),
            owner: owner.into(),
            root: root.into(),
            generation,
            project_id: project_id.into(),
            scene_path: scene.map(str::to_owned),
            data: Mutex::new(Data {
                state: "starting",
                error: None,
                exit_code: None,
                context: None,
                native: None,
                native_messages: Vec::new(),
                logs: VecDeque::new(),
                cursor: 0,
                last_seq: 0,
                expires: Instant::now() + LEASE,
                finished: None,
            }),
            cancel,
            done,
            control,
            receiver: Mutex::new(Some(receiver)),
        })
    }
    pub fn finished(&self) -> bool {
        *self.done.borrow()
    }
    pub fn expired(&self) -> bool {
        Instant::now() > self.data.lock().unwrap().expires
    }
    pub fn forgettable(&self) -> bool {
        self.data
            .lock()
            .unwrap()
            .finished
            .is_some_and(|t| t.elapsed() > Duration::from_secs(60))
    }
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }
    pub async fn stop(&self) {
        self.cancel();
        let mut done = self.done.subscribe();
        let _ = done.wait_for(|done| *done).await;
    }
    fn snapshot_of(&self, d: &Data) -> Value {
        let mut value = json!({"id":self.id,"state":d.state,"projectId":self.project_id});
        if let Some(scene) = &self.scene_path {
            value["scenePath"] = json!(scene);
        }
        if let Some(message) = &d.error {
            value["error"] = json!(message);
        }
        if let Some(code) = d.exit_code {
            value["exitCode"] = json!(code);
        }
        value
    }
    pub fn snapshot(&self) -> Value {
        self.snapshot_of(&self.data.lock().unwrap())
    }
    pub fn poll(&self, cursor: u64) -> Value {
        let mut d = self.data.lock().unwrap();
        d.expires = Instant::now() + LEASE;
        let truncated = d
            .logs
            .front()
            .and_then(|l| l["cursor"].as_u64())
            .is_some_and(|first| cursor.saturating_add(1) < first);
        let mut size = 0;
        let mut logs = Vec::new();
        for line in d
            .logs
            .iter()
            .filter(|l| l["cursor"].as_u64().unwrap_or(0) > cursor)
        {
            size += line["text"].as_str().unwrap_or("").len();
            if logs.len() >= 200 || size > 32 * 1024 {
                break;
            }
            logs.push(line.clone());
        }
        let cursor = logs
            .last()
            .and_then(|l| l["cursor"].as_u64())
            .unwrap_or(cursor.min(d.cursor));
        json!({"run":self.snapshot_of(&d),"logs":logs,"cursor":cursor,"truncated":truncated})
    }
    fn log(&self, stream: &str, mut text: &str) {
        let mut d = self.data.lock().unwrap();
        while !text.is_empty() {
            let mut end = text.len().min(LOG_CHUNK_BYTES);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            d.cursor += 1;
            let cursor = d.cursor;
            d.logs
                .push_back(json!({"cursor":cursor,"stream":stream,"text":&text[..end]}));
            text = &text[end..];
        }
        // ponytail: a bounded tail, not a persisted log database; add export if needed.
        while d.logs.len() > 5_000 {
            d.logs.pop_front();
        }
    }
    pub fn attach(&self, connection: &str) -> StudioResult<()> {
        let mut d = self.data.lock().unwrap();
        if d.native.as_deref().is_some_and(|id| id != connection) {
            return Err(error("This game already has a native view."));
        }
        if self.finished() {
            return Err(error("This game has stopped."));
        }
        d.native = Some(connection.into());
        Ok(())
    }
    pub fn is_native(&self, connection: &str) -> bool {
        self.data.lock().unwrap().native.as_deref() == Some(connection)
    }
    pub fn surface(&self) -> Value {
        let mut d = self.data.lock().unwrap();
        let messages = std::mem::take(&mut d.native_messages);
        json!({"contextId":d.context,"run":self.snapshot_of(&d),"messages":messages})
    }
    pub async fn control(&self, params: &Value) -> StudioResult<()> {
        let seq = params["seq"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| error("Missing input sequence."))?;
        let events = params["events"]
            .as_array()
            .filter(|a| a.len() <= 256)
            .ok_or_else(|| error("Invalid input batch."))?;
        let messages = events
            .iter()
            .map(input_message)
            .collect::<StudioResult<Vec<_>>>()?;
        let (done, answer) = oneshot::channel();
        {
            let mut d = self.data.lock().unwrap();
            if seq <= d.last_seq {
                return Err(error("Duplicate or stale input sequence."));
            }
            if d.state != "running" {
                return Err(error("The game is not running."));
            }
            self.control
                .try_send(Control { messages, done })
                .map_err(|_| error("The game input queue is full or closed."))?;
            d.last_seq = seq;
        }
        tokio::time::timeout(Duration::from_secs(3), answer)
            .await
            .map_err(|_| error("Godot did not accept input."))?
            .map_err(|_| error("The game disconnected."))?
    }
    pub fn launch(self: &Arc<Self>, engine: PathBuf, project: PathBuf, scene: Option<PathBuf>) {
        let run = Arc::clone(self);
        let controls = self
            .receiver
            .lock()
            .unwrap()
            .take()
            .expect("run launched once");
        tokio::spawn(async move {
            let result = run.execute(engine, project, scene, controls).await;
            let mut d = run.data.lock().unwrap();
            d.context = None;
            d.finished = Some(Instant::now());
            if *run.cancel.borrow() {
                d.state = "stopped";
            } else {
                match result {
                    Ok(code) => {
                        d.exit_code = code;
                        d.state = if code == Some(0) { "exited" } else { "failed" };
                        if d.state == "failed" {
                            d.error = Some("Godot exited unexpectedly. See the run log.".into());
                        }
                    }
                    Err(message) => {
                        d.state = "failed";
                        d.error = Some(message);
                    }
                }
            }
            run.done.send_replace(true);
        });
    }
    async fn execute(
        self: &Arc<Self>,
        engine: PathBuf,
        project: PathBuf,
        scene: Option<PathBuf>,
        mut controls: mpsc::Receiver<Control>,
    ) -> Result<Option<i32>, String> {
        let mut cancelled = self.cancel.subscribe();
        if *cancelled.borrow() {
            return Ok(None);
        }
        self.log("stdout", "Importing project resources…\n");
        let mut import = cadre_process::tokio_command(&engine);
        import
            .args(["--headless", "--editor", "--import", "--path"])
            .arg(&project)
            .current_dir(&project);
        let mut import = self.spawn(import)?;
        let imported = tokio::select! {
            _=cancelled.changed()=>{kill(&mut import).await;return Ok(None);}
            result=tokio::time::timeout(Duration::from_secs(120),import.wait())=>result,
        };
        match imported {
            Ok(Ok(status)) if status.success() => {}
            Ok(Ok(_)) => return Err("Godot could not import this project. See the run log.".into()),
            other => {
                kill(&mut import).await;
                return Err(format!("Project import failed or timed out: {other:?}"));
            }
        }
        if *cancelled.borrow() {
            return Ok(None);
        }
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let mut command = cadre_process::tokio_command(&engine);
        command
            .arg("--path")
            .arg(&project)
            .args([
                "--remote-debug",
                &format!("tcp://{address}"),
                "--editor-pid",
                &std::process::id().to_string(),
                "--wid",
                "1",
                "--embedded",
                "--ignore-error-breaks",
                "--single-window",
                "--resolution",
                "960x540",
            ])
            .current_dir(&project);
        if let Some(scene) = scene {
            command.arg(scene);
        }
        let mut child = self.spawn(command)?;
        let Some(godot) = child.id() else {
            kill(&mut child).await;
            return Err("Godot exited before it could be identified.".into());
        };
        let accepted = tokio::select! {
            _=cancelled.changed()=>{kill(&mut child).await;return Ok(None);}
            result=child.wait()=>return result.map(|s|s.code()).map_err(|e|e.to_string()),
            result=tokio::time::timeout(Duration::from_secs(20),accept_from(&listener,godot,|line|self.log("stderr",line)))=>result,
        };
        let stream = match accepted {
            Ok(Ok(stream)) => stream,
            _ => {
                kill(&mut child).await;
                return Err(
                    "Godot did not connect its embedded display. Use the Godot 4.7 editor binary."
                        .into(),
                );
            }
        };
        drop(listener);
        let (mut reader, mut writer) = stream.into_split();
        let (messages, mut incoming) = mpsc::channel(32);
        let read_task = tokio::spawn(async move {
            loop {
                let result = read_message(&mut reader).await;
                let terminal = result.is_err();
                if messages.send(result).await.is_err() || terminal {
                    break;
                }
            }
        });
        let mut thread_id = None;
        let handshake = tokio::time::sleep(Duration::from_secs(20));
        tokio::pin!(handshake);
        let outcome = loop {
            tokio::select! {
                _=cancelled.changed()=>{kill(&mut child).await;break Ok(None);}
                result=child.wait()=>break result.map(|s|s.code()).map_err(|e|e.to_string()),
                _=&mut handshake,if thread_id.is_none()=>{kill(&mut child).await;break Err("Godot did not publish an embedded game surface.".into());}
                message=incoming.recv()=>{
                    match message {
                        Some(Ok(message))=>{
                            match codec::context_id(&message) {
                                Ok(Some(context))=>{thread_id=Some(message.thread_id);let mut d=self.data.lock().unwrap();d.context=Some(context);d.state="running";}
                                Err(e)=>{kill(&mut child).await;break Err(e.to_string());}
                                _=>{}
                            }
                            if surface_message(&message) {
                                let args=message.args.iter().map(variant_json).collect::<Vec<_>>();
                                let overflow = {
                                    let mut d=self.data.lock().unwrap();
                                    if d.native_messages.len() >= 128 { true } else {
                                        d.native_messages.push(json!({"method":message.name,"args":args}));
                                        false
                                    }
                                };
                                if overflow {
                                    kill(&mut child).await;
                                    break Err("Godot native state queue overflowed.".into());
                                }
                            }
                        }
                        Some(Err(e))=>{
                            // The socket often closes just before SIGCHLD/exit is observable.
                            // Preserve a real process exit instead of turning exit(0) into failure.
                            if e.kind()==io::ErrorKind::UnexpectedEof {
                                if let Ok(result)=tokio::time::timeout(Duration::from_millis(200),child.wait()).await {
                                    break result.map(|status|status.code()).map_err(|error|error.to_string());
                                }
                            }
                            kill(&mut child).await;break Err(format!("Godot embedded display disconnected: {e}"));
                        }
                        None=>{kill(&mut child).await;break Err("Godot embedded display disconnected.".into());}
                    }
                }
                Some(control)=controls.recv()=>{
                    let writing=async {
                        let thread=thread_id.ok_or_else(||error("Godot has not published its main thread."))?;
                        for (name,args) in control.messages {
                            let packet=codec::encode_message(name,&args,thread).map_err(|e|error(&e.to_string()))?;
                            writer.write_all(&packet).await.map_err(|e|error(&e.to_string()))?;
                        }
                        Ok(())
                    };
                    let result=tokio::select! {
                        _=cancelled.changed()=>{kill(&mut child).await;break Ok(None);}
                        result=tokio::time::timeout(Duration::from_secs(2),writing)=>result.map_err(|_|error("Godot input batch timed out.")).and_then(|result|result),
                    };
                    let failed=result.is_err();let _=control.done.send(result);
                    if failed {kill(&mut child).await;break Err("Godot input disconnected.".into());}
                }
            }
        };
        read_task.abort();
        let _ = read_task.await;
        outcome
    }
    fn spawn(self: &Arc<Self>, mut command: Command) -> Result<OwnedChild, String> {
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        command.process_group(0);
        let mut owned = OwnedChild::spawn(command).map_err(|error| error.to_string())?;
        if let Some(stdout) = owned.take_stdout() {
            drain(stdout, Arc::clone(self), "stdout");
        }
        if let Some(stderr) = owned.take_stderr() {
            drain(stderr, Arc::clone(self), "stderr");
        }
        Ok(owned)
    }
}
/// Accept the first connection to `listener` whose client end is held by the Godot process `godot`
/// or one of its descendants (#995; the why, and the fail-closed choice, are documented on
/// `cadre_daemon_support::loopback_peer`). Any other loopback client — and any connection the
/// lookup cannot attribute — is dropped and logged, and the listener keeps waiting.
async fn accept_from(
    listener: &TcpListener,
    godot: u32,
    log: impl Fn(&str),
) -> io::Result<TcpStream> {
    accept_owned(listener, log, move |peer, address| {
        cadre_daemon_support::loopback_peer::held_by_tree(godot, peer, address)
    })
    .await
}
/// Refusals logged one by one; past this, one line says the rest are being refused silently, so a
/// local flood of connections cannot also flood the bounded run log.
const LOGGED_REFUSALS: u32 = 8;
/// `accept_from` with the ownership lookup injected, so a test can stand in for the OS tables.
async fn accept_owned<F>(
    listener: &TcpListener,
    log: impl Fn(&str),
    owned: F,
) -> io::Result<TcpStream>
where
    F: Fn(SocketAddr, SocketAddr) -> io::Result<bool> + Clone + Send + 'static,
{
    let address = listener.local_addr()?;
    let mut refused = 0u32;
    loop {
        let (stream, peer) = listener.accept().await?;
        let lookup = owned.clone();
        let verdict = tokio::task::spawn_blocking(move || lookup(peer, address))
            .await
            .map_err(io::Error::other)
            .and_then(|result| result);
        let reason = match verdict {
            // The tables were read after `accept`. Had this connection been reset in between, its
            // source port would be free again and the entry found could be a *new* connection
            // (Godot's) from the same port — so the accepted stream must still be the live one.
            Ok(true) if still_connected(&stream, peer) => return Ok(stream),
            Ok(true) => "it closed before its owner could be confirmed".to_owned(),
            Ok(false) => "it does not belong to this game's Godot process".to_owned(),
            Err(error) => format!("could not tell which process owns it ({error})"),
        };
        refused = refused.saturating_add(1);
        if refused <= LOGGED_REFUSALS {
            log(&format!(
                "Refused a debugger connection from {peer}: {reason}.\n"
            ));
        } else if refused == LOGGED_REFUSALS + 1 {
            log("Refusing further debugger connections without logging each one.\n");
        }
    }
}
/// The accepted stream is still the connected one from `peer`: no pending error (a reset), the
/// kernel still reports the same remote address, and a read would not fail.
///
/// The last test is Windows': there a reset is neither a pending socket error nor a failing
/// `getpeername`, so a connection reset during the lookup passed the first two and was handed to
/// the debugger bridge dead (nightly Windows job, #1414). A non-blocking `peek` asks the socket
/// itself; "would block" is a live connection that has not spoken yet, and end-of-stream with
/// nothing to read is a peer that closed without ever speaking, on every platform.
fn still_connected(stream: &TcpStream, peer: SocketAddr) -> bool {
    matches!(stream.take_error(), Ok(None))
        && stream.peer_addr().is_ok_and(|now| now == peer)
        && !read_would_fail(stream)
}
fn read_would_fail(stream: &TcpStream) -> bool {
    let mut byte = [std::mem::MaybeUninit::<u8>::uninit()];
    match socket2::SockRef::from(stream).peek(&mut byte) {
        Ok(read) => read == 0,
        Err(error) => !matches!(
            error.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        ),
    }
}
fn drain(mut pipe: impl AsyncRead + Unpin + Send + 'static, run: Arc<Run>, stream: &'static str) {
    tokio::spawn(async move {
        let mut bytes = [0u8; LOG_CHUNK_BYTES];
        let mut pending = 0;
        loop {
            let count = pipe.read(&mut bytes[pending..]).await.unwrap_or(0);
            if count == 0 {
                if pending > 0 {
                    run.log(stream, &String::from_utf8_lossy(&bytes[..pending]));
                }
                break;
            }
            let total = pending + count;
            let end = complete_utf8_prefix(&bytes[..total]);
            run.log(stream, &String::from_utf8_lossy(&bytes[..end]));
            bytes.copy_within(end..total, 0);
            pending = total - end; // At most the three incomplete bytes of one UTF-8 scalar.
        }
    });
}
fn complete_utf8_prefix(bytes: &[u8]) -> usize {
    let mut offset = 0;
    while offset < bytes.len() {
        match std::str::from_utf8(&bytes[offset..]) {
            Ok(_) => return bytes.len(),
            Err(error) => {
                offset += error.valid_up_to();
                match error.error_len() {
                    Some(length) => offset += length,
                    None => return offset,
                }
            }
        }
    }
    offset
}
async fn kill(child: &mut OwnedChild) {
    child.kill_group();
    let _ = child.child.start_kill();
    let _ = child.child.wait().await;
}
async fn read_message(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Message> {
    loop {
        let length = reader.read_u32_le().await? as usize;
        if !(4..=codec::MAX_FRAME_BYTES).contains(&length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Godot debugger frame length.",
            ));
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await?;
        match codec::decode_message(&body) {
            Ok(message) => return Ok(message),
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => continue,
            Err(e) => return Err(e),
        }
    }
}
fn error(message: &str) -> StudioError {
    StudioError::recoverable("RUN_CONTROL", message)
}
fn input_message(event: &Value) -> StudioResult<(&'static str, Vec<Variant>)> {
    let integer = |key: &str| {
        event[key]
            .as_i64()
            .ok_or_else(|| error("Invalid native input."))
    };
    let bytes = || -> StudioResult<Vec<u8>> {
        let array = event["data"]
            .as_array()
            .filter(|a| a.len() <= 4096)
            .ok_or_else(|| error("Invalid native input bytes."))?;
        array
            .iter()
            .map(|v| {
                v.as_u64()
                    .filter(|n| *n <= 255)
                    .map(|n| n as u8)
                    .ok_or_else(|| error("Invalid native input byte."))
            })
            .collect()
    };
    Ok(match event["kind"].as_str() {
        Some("input") => {
            let data = bytes()?;
            codec::validate_input_event(&data).map_err(|e| error(&e.to_string()))?;
            ("embed:event", vec![Variant::Bytes(data)])
        }
        Some("displayState") => {
            let data = bytes()?;
            codec::DisplayState::decode(&data).map_err(|e| error(&e.to_string()))?;
            ("embed:ds_state", vec![Variant::Bytes(data)])
        }
        Some("windowEvent") => {
            let value = integer("event")?;
            if !(0..=3).contains(&value) {
                return Err(error("Invalid native window event."));
            }
            ("embed:win_event", vec![Variant::Int(value)])
        }
        Some("notification") => {
            let value = integer("notification")?;
            if !matches!(value, 2016 | 2017) {
                return Err(error("Invalid native focus notification."));
            }
            ("embed:notification", vec![Variant::Int(value)])
        }
        Some("resize") => {
            let w = integer("width")?;
            let h = integer("height")?;
            if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
                return Err(error("Invalid game size."));
            }
            (
                "embed:window_size",
                vec![Variant::Vector2i(w as i32, h as i32)],
            )
        }
        Some("releaseMouse") => ("embed:mouse_set_mode", vec![Variant::Int(0)]),
        _ => return Err(error("Unknown native input event.")),
    })
}
fn surface_message(message: &Message) -> bool {
    match (message.name.as_str(), message.args.as_slice()) {
        ("game_view:mouse_set_mode", [Variant::Int(mode)]) => (0..=4).contains(mode),
        ("game_view:cursor_set_shape", [Variant::Int(shape)]) => (0..=16).contains(shape),
        ("game_view:warp_mouse", [Variant::Vector2i(x, y)]) => {
            x.unsigned_abs() <= 16384 && y.unsigned_abs() <= 16384
        }
        ("game_view:warp_mouse", [Variant::Vector2(x, y)]) => {
            x.is_finite() && y.is_finite() && x.abs() <= 16384. && y.abs() <= 16384.
        }
        _ => false,
    }
}

fn variant_json(v: &Variant) -> Value {
    match v {
        Variant::Nil => Value::Null,
        Variant::Bool(b) => json!(b),
        Variant::Int(n) => json!(n),
        Variant::Float(n) => json!(n),
        Variant::String(s) => json!(s),
        Variant::Vector2(x, y) => json!([x, y]),
        Variant::Vector2i(x, y) => json!([x, y]),
        Variant::Bytes(b) => json!(b),
        Variant::Array(values) => json!(values.iter().map(variant_json).collect::<Vec<_>>()),
        Variant::Dictionary(_) => Value::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run() -> Arc<Run> {
        Run::new(
            &PluginContextRef {
                machine_id: "m".into(),
                session_id: Some("s".into()),
                workspace_path: None,
            },
            "i",
            "c",
            Path::new("/tmp"),
            ".",
            None,
            1,
        )
    }
    /// #995: a loopback client that is not the Godot child connects first, inside the start-up
    /// window. It is refused and logged, and the listener goes on to accept the child's connection.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[tokio::test]
    async fn the_listener_refuses_a_stranger_and_accepts_the_godot_child() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut stranger = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stranger.write_all(b"stranger").await.unwrap();
        // Stands in for Godot: a child process that connects after the stranger did.
        #[cfg(unix)]
        let mut godot = {
            let mut cmd = cadre_process::tokio_command("bash");
            cmd.args([
                "-c",
                &format!("exec 3<>/dev/tcp/127.0.0.1/{port}; printf godot >&3; read -r _"),
            ])
            .stdin(std::process::Stdio::piped())
            .kill_on_drop(true);
            cmd.spawn().unwrap()
        };
        #[cfg(windows)]
        let mut godot = {
            let script = format!(
                "$c=[System.Net.Sockets.TcpClient]::new('127.0.0.1',{port});\
                 $s=$c.GetStream();\
                 $b=[System.Text.Encoding]::ASCII.GetBytes('godot');\
                 $s.Write($b,0,$b.Length);$s.Flush();\
                 Start-Sleep -Seconds 30"
            );
            let mut cmd = cadre_process::tokio_command("powershell.exe");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            OwnedChild::spawn(cmd).unwrap()
        };
        let refusals = Mutex::new(Vec::new());
        let mut stream = tokio::time::timeout(
            Duration::from_secs(15),
            accept_from(&listener, godot.id().unwrap(), |line| {
                refusals.lock().unwrap().push(line.to_owned())
            }),
        )
        .await
        .expect("the child's connection is accepted")
        .unwrap();
        let mut greeting = [0u8; 5];
        tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut greeting))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&greeting, b"godot");
        let refusals = refusals.into_inner().unwrap();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert!(
            refusals[0].contains("does not belong to this game"),
            "{refusals:?}"
        );
        // The stranger's socket was closed rather than kept: EOF, or a reset because the bytes it
        // sent were never read.
        let mut rest = Vec::new();
        let read = stranger.read_to_end(&mut rest).await;
        assert!(
            matches!(read, Ok(0))
                || read.is_err_and(|e| e.kind() == io::ErrorKind::ConnectionReset)
        );
        #[cfg(unix)]
        let _ = godot.kill().await;
        #[cfg(windows)]
        kill(&mut godot).await;
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn owned_child_terminates_descendant_process_on_kill() {
        let mut cmd = cadre_process::tokio_command("sh");
        cmd.args(["-c", "sleep 60 & echo $!; wait"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .process_group(0);
        let mut owned = OwnedChild::spawn(cmd).unwrap();
        let mut stdout = owned.take_stdout().unwrap();
        let mut line = Vec::new();
        let mut buf = [0u8; 64];
        let grandchild_pid: i32 = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let n = stdout.read(&mut buf).await.unwrap();
                assert!(n > 0, "parent exited before printing grandchild PID");
                line.extend_from_slice(&buf[..n]);
                if let Some(pos) = line.iter().position(|&b| b == b'\n') {
                    let text = std::str::from_utf8(&line[..pos]).unwrap().trim();
                    break text.parse::<i32>().unwrap();
                }
            }
        })
        .await
        .expect("grandchild PID printed");

        kill(&mut owned).await;

        let alive = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let output = cadre_process::tokio_command("ps")
                    .args(["-o", "stat=", "-p", &grandchild_pid.to_string()])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output()
                    .await
                    .unwrap();
                let stat = String::from_utf8_lossy(&output.stdout);
                let stat = stat.trim();
                if !output.status.success() || stat.is_empty() || stat.starts_with('Z') {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or(true);
        assert!(
            !alive,
            "Unix process group kill must terminate grandchild PID {grandchild_pid}"
        );
    }
    #[cfg(windows)]
    #[tokio::test]
    async fn owned_child_terminates_descendant_process_on_kill() {
        let mut cmd = cadre_process::tokio_command("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$child = Start-Process -FilePath 'powershell.exe' -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 60' -WindowStyle Hidden -PassThru; Write-Output $child.Id; Start-Sleep -Seconds 60",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
        let mut owned = OwnedChild::spawn(cmd).unwrap();
        let mut stdout = owned.take_stdout().unwrap();
        let mut line = Vec::new();
        let mut buf = [0u8; 64];
        let grandchild_pid: u32 = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let n = stdout.read(&mut buf).await.unwrap();
                assert!(n > 0, "parent exited before printing grandchild PID");
                line.extend_from_slice(&buf[..n]);
                if let Some(pos) = line.iter().position(|&b| b == b'\n') {
                    let text = std::str::from_utf8(&line[..pos]).unwrap().trim();
                    break text.parse::<u32>().unwrap();
                }
            }
        })
        .await
        .expect("grandchild PID printed");

        kill(&mut owned).await;

        let alive = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let check = cadre_process::tokio_command("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        &format!(
                            "if (Get-Process -Id {grandchild_pid} -ErrorAction SilentlyContinue) {{ exit 0 }} else {{ exit 1 }}"
                        ),
                    ])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await
                    .unwrap();
                if !check.success() {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap_or(true);
        assert!(
            !alive,
            "Win32 Job Object must terminate grandchild PID {grandchild_pid} on kill"
        );
    }
    /// #995 review: a stranger connects, sends forged bytes and resets. If Godot then reused the
    /// freed source port before the lookup ran, the tables would vouch for Godot's socket while the
    /// accepted stream is still the stranger's. The lookup here vouches for every connection (as
    /// the tables would in that race) and resets the stranger mid-lookup; the reset stream must
    /// still be refused, and the next live connection accepted.
    #[tokio::test]
    async fn a_connection_reset_during_the_lookup_is_refused_even_if_vouched_for() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let mut stranger = TcpStream::connect(address).await.unwrap();
        stranger.write_all(b"forged").await.unwrap();
        // SO_LINGER 0: dropping the socket sends a reset rather than a FIN.
        #[allow(deprecated)] // Deprecated only because a non-zero linger blocks on drop.
        stranger.set_linger(Some(Duration::ZERO)).unwrap();
        let stranger = Arc::new(Mutex::new(Some(stranger.into_std().unwrap())));
        let reset = Arc::clone(&stranger);
        let lookup = move |_peer: SocketAddr, _listener: SocketAddr| {
            if let Some(socket) = reset.lock().unwrap().take() {
                drop(socket);
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(true)
        };
        let refusals = Mutex::new(Vec::new());
        let accepting = accept_owned(
            &listener,
            |line| refusals.lock().unwrap().push(line.to_owned()),
            lookup,
        );
        let connecting = async {
            // Only once the stranger has been dealt with.
            while stranger.lock().unwrap().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let mut godot = TcpStream::connect(address).await.unwrap();
            godot.write_all(b"godot").await.unwrap();
            godot
        };
        let (accepted, _godot) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(accepting, connecting)
        })
        .await
        .expect("a live connection is accepted");
        let mut greeting = [0u8; 5];
        let mut accepted = accepted.unwrap();
        tokio::time::timeout(Duration::from_secs(10), accepted.read_exact(&mut greeting))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&greeting, b"godot");
        let refusals = refusals.into_inner().unwrap();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert!(refusals[0].contains("closed before"), "{refusals:?}");
    }
    /// The orderly twin of the reset above: a connection that closes without ever sending a byte
    /// while its owner is looked up is refused too, rather than handed to the bridge at
    /// end-of-stream, and the next live connection is accepted.
    #[tokio::test]
    async fn a_connection_closed_silently_during_the_lookup_is_refused_even_if_vouched_for() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let stranger = TcpStream::connect(address).await.unwrap();
        let stranger = Arc::new(Mutex::new(Some(stranger.into_std().unwrap())));
        let closing = Arc::clone(&stranger);
        let lookup = move |_peer: SocketAddr, _listener: SocketAddr| {
            if let Some(socket) = closing.lock().unwrap().take() {
                drop(socket); // A FIN: no linger set, nothing written.
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(true)
        };
        let refusals = Mutex::new(Vec::new());
        let accepting = accept_owned(
            &listener,
            |line| refusals.lock().unwrap().push(line.to_owned()),
            lookup,
        );
        let connecting = async {
            while stranger.lock().unwrap().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let mut godot = TcpStream::connect(address).await.unwrap();
            godot.write_all(b"godot").await.unwrap();
            godot
        };
        let (accepted, _godot) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(accepting, connecting)
        })
        .await
        .expect("a live connection is accepted");
        let mut greeting = [0u8; 5];
        tokio::time::timeout(
            Duration::from_secs(10),
            accepted.unwrap().read_exact(&mut greeting),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(&greeting, b"godot");
        let refusals = refusals.into_inner().unwrap();
        assert_eq!(refusals.len(), 1, "{refusals:?}");
        assert!(refusals[0].contains("closed before"), "{refusals:?}");
    }
    #[test]
    fn logs_are_bounded_and_poll_advances_without_duplicates() {
        let run = run();
        for _ in 0..5010 {
            run.log("stdout", "line\n");
        }
        let first = run.poll(0);
        assert_eq!(first["truncated"], true);
        assert_eq!(first["logs"].as_array().unwrap().len(), 200);
        let next = run.poll(first["cursor"].as_u64().unwrap());
        assert!(next["logs"][0]["cursor"].as_u64().unwrap() > first["cursor"].as_u64().unwrap());
        assert_eq!(run.data.lock().unwrap().logs.len(), 5000);
    }
    #[tokio::test]
    async fn input_is_bound_to_one_native_connection_and_rejects_replays() {
        let run = run();
        run.attach("n").unwrap();
        assert!(run.attach("other").is_err());
        run.data.lock().unwrap().state = "running";
        run.data.lock().unwrap().last_seq = 2;
        assert!(run.control(&json!({"seq":2,"events":[]})).await.is_err());
        assert!(run
            .control(&json!({"seq":3,"events":[{"kind":"resize","width":-1,"height":20}]}))
            .await
            .is_err());
    }
    #[test]
    fn lease_expiry_and_cancellation_are_not_tied_to_ui_cleanup() {
        let run = run();
        run.data.lock().unwrap().expires = Instant::now() - Duration::from_secs(1);
        assert!(run.expired());
        run.poll(0);
        assert!(!run.expired());
        run.cancel();
        assert!(*run.cancel.borrow());
    }
    #[test]
    fn native_window_and_application_notifications_are_allowlisted() {
        for event in 0..=3 {
            assert!(input_message(&json!({"kind":"windowEvent","event":event})).is_ok());
        }
        for event in [-1, 4, 9, i64::MAX] {
            assert!(input_message(&json!({"kind":"windowEvent","event":event})).is_err());
        }
        for notification in [2016, 2017] {
            assert!(
                input_message(&json!({"kind":"notification","notification":notification})).is_ok()
            );
        }
        for notification in [-1, 0, 1, 2015, 2018, i64::MAX] {
            assert!(
                input_message(&json!({"kind":"notification","notification":notification})).is_err()
            );
        }
    }
    #[tokio::test]
    async fn logs_preserve_utf8_across_reads_and_bound_each_text_chunk() {
        let run = run();
        let (mut writer, reader) = tokio::io::duplex(1);
        drain(reader, Arc::clone(&run), "stdout");
        let expected = "A中文🙂B\n";
        for byte in expected.as_bytes() {
            writer.write_all(&[*byte]).await.unwrap();
        }
        drop(writer);
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let complete = run
                    .data
                    .lock()
                    .unwrap()
                    .logs
                    .back()
                    .is_some_and(|entry| entry["text"].as_str().unwrap().ends_with('\n'));
                if complete {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let text = run
            .data
            .lock()
            .unwrap()
            .logs
            .iter()
            .map(|entry| entry["text"].as_str().unwrap())
            .collect::<String>();
        assert_eq!(text, expected);
        run.log("stdout", &"中".repeat(4096));
        assert!(run
            .data
            .lock()
            .unwrap()
            .logs
            .iter()
            .all(|entry| entry["text"].as_str().unwrap().len() <= 4096));
    }
}
