//! One private Codex app-server per gridspace process, one connection per TUI.
//! The host runs without a console. A launcher runs in each pane so the TUI
//! keeps that pane's terminal, working directory and command-line options.
use async_io::{Async, Timer};
use async_tungstenite::{accept_async, client_async, tungstenite::Message};
use futures_lite::{future, StreamExt};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, thread};
use uds_windows::{UnixListener, UnixStream};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::{GetCurrentProcess, CREATE_NO_WINDOW};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn main() {
    match run() {
        Ok(code) => process::exit(code),
        Err(e) => {
            eprintln!("gridspace: Codex launch failed: {e}");
            process::exit(1);
        }
    }
}

fn find_codex() -> Result<PathBuf> {
    // Include the npm shim, without searching the workspace for executables.
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| [dir.join("codex.exe"), dir.join("codex.cmd")])
        .find(|file| file.is_file())
        .ok_or_else(|| "codex.exe or codex.cmd not found on PATH".into())
}

// The host is the only process holding this unnamed, non-inheritable job
// handle. Windows closes it on process exit, killing the entire server tree
// (including npm's cmd/node shims) even if the host is terminated abruptly.
fn bind_server_lifetime() -> windows::core::Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the buffer is live for the call. Join before starting children.
    unsafe {
        let job = CreateJobObjectW(None, None)?;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        AssignProcessToJobObject(job, GetCurrentProcess())
    }
}

fn host(codex: &Path, socket: &Path) -> Result<i32> {
    bind_server_lifetime()?;
    // The app holds the write end for its entire lifetime. EOF also covers a crash.
    let parent = thread::spawn(|| io::copy(&mut io::stdin().lock(), &mut io::sink()));
    let mut server = Command::new(codex)
        .args(["app-server", "--remote-control", "--listen"])
        .arg(format!("unix://{}", socket.display()))
        .env("GRIDSPACE_PANE", "0")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    while !parent.is_finished() && server.try_wait()?.is_none() {
        thread::sleep(Duration::from_millis(150));
    }
    // A job termination skips the app-server's normal socket cleanup.
    let _ = fs::remove_file(socket);
    Ok(0)
}

fn run() -> Result<i32> {
    let codex = find_codex()?;
    let socket = PathBuf::from(env::var("GRIDSPACE_CODEX_SOCKET")?);
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--host"] {
        return host(&codex, &socket);
    }
    let pane = env::var("GRIDSPACE_PANE")?.parse::<u64>()?;
    let local = socket.with_extension(format!("{}.sock", process::id()));
    let mut cli = Command::new(&codex);
    match connect_pane(&socket, &local, pane) {
        Ok(()) => cli.args(client_args(
            args,
            &format!("unix://{}", local.display()),
            &env::current_dir()?,
        )),
        Err(_) => {
            eprintln!("gridspace: Codex server unavailable, using --no-daemon without Remote Control");
            cli.args(args)
        }
    };
    let status = cli.status();
    let _ = fs::remove_file(local);
    Ok(status?.code().unwrap_or(1))
}

fn client_args(mut args: Vec<String>, address: &str, cwd: &Path) -> Vec<String> {
    // Replace the standalone option after PowerShell has parsed quoted arguments.
    if let Some(i) = args.iter().position(|a| a == "--no-daemon") {
        let mut remote = vec!["--remote".into(), address.into()];
        // A remote server otherwise defaults to its own working directory.
        if !args
            .iter()
            .any(|a| a == "--cd" || a.starts_with("--cd=") || a.starts_with("-C"))
        {
            remote.extend(["--cd".into(), cwd.display().to_string()]);
        }
        args.splice(i..=i, remote);
    }
    args
}

fn connect_pane(socket: &Path, local: &Path, pane: u64) -> Result<()> {
    let start = Instant::now();
    let upstream = loop {
        if let Ok(stream) = UnixStream::connect(socket) {
            break stream;
        }
        if start.elapsed() >= Duration::from_secs(6) {
            return Err("server startup timed out".into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    // Verify the server before replacing --no-daemon. Both sockets are inside
    // the private directory created by Codex itself, never on a TCP port.
    let upstream = Async::new(upstream)?;
    let result: Result<()> = future::block_on(future::or(
        async {
            let (mut ws, _) = client_async("ws://localhost/", &upstream).await?;
            ws.close(None).await?;
            Ok(())
        },
        async {
            Timer::after(Duration::from_secs(4)).await;
            Err("handshake timed out".into())
        },
    ));
    result?;
    let listener = UnixListener::bind(local)?;
    let socket = socket.to_owned();
    thread::spawn(move || {
        while let Ok((client, _)) = listener.accept() {
            let socket = socket.clone();
            thread::spawn(move || {
                let _ = future::block_on(bridge(client, &socket, pane));
            });
        }
    });
    Ok(())
}

// A response belongs to this pane only when its id matches a request sent
// over THIS connection. In particular ignore broadcast thread/started events
// and the TUI's ephemeral title-generation threads.
#[derive(Default)]
struct Requests {
    pending: HashSet<Value>,
    thread: Option<String>,
    prompt: Option<String>,
}

impl Requests {
    fn observe(&mut self, from_client: bool, text: &str) -> Option<(&'static str, &str, Option<String>)> {
        let msg: Value = serde_json::from_str(text).ok()?;
        let method = msg["method"].as_str();
        let params = &msg["params"];
        if from_client {
            if matches!(method, Some("thread/start" | "thread/resume" | "thread/fork")) && params["ephemeral"] != true {
                self.pending.insert(msg.get("id")?.clone());
            } else if method == Some("turn/start") && params["threadId"].as_str()? == self.thread.as_deref()? {
                // Keep only the same short preview as the prompt hook, never
                // the whole request or attachments. Wait for turn/started.
                self.prompt = params["input"]
                    .as_array()?
                    .iter()
                    .find_map(|part| part["text"].as_str())
                    .map(|text| text.chars().take(200).collect());
            }
            return None;
        }
        if method.is_none() && self.pending.remove(msg.get("id")?) {
            let id = msg["result"]["thread"]["id"].as_str().filter(|s| !s.is_empty())?;
            self.thread = Some(id.to_owned());
            self.prompt = None;
            return Some(("CodexBind", self.thread.as_deref()?, None));
        }
        // Codex can time out its hooks during concurrent turns. Its own turn
        // notifications are authoritative, but only for the bound thread.
        let thread = self.thread.as_deref()?;
        if params["threadId"].as_str() != Some(thread) {
            return None;
        }
        match method? {
            "turn/started" => Some(("CodexWorking", thread, self.prompt.take())),
            "turn/completed" => Some(("CodexDone", thread, None)),
            "item/commandExecution/requestApproval"
            | "item/fileChange/requestApproval"
            | "item/permissions/requestApproval" => {
                let detail = match params["command"].as_str() {
                    Some(cmd) => format!(
                        "Codex needs your permission to run {}",
                        cmd.chars().take(120).collect::<String>()
                    ),
                    None => "Codex needs your permission".to_owned(),
                };
                Some(("CodexApproval", thread, Some(detail)))
            }
            _ => None,
        }
    }
}

async fn bridge(stream: UnixStream, socket: &Path, pane: u64) -> Result<()> {
    let client = Async::new(stream)?;
    let mut ui = accept_async(&client).await?;
    let upstream = Async::new(UnixStream::connect(socket)?)?;
    let (mut server, _) = client_async("ws://localhost/", &upstream).await?;
    let mut requests = Requests::default();
    loop {
        let (from_client, frame) = future::race(async { (true, ui.next().await) }, async {
            (false, server.next().await)
        })
        .await;
        let Some(frame) = frame else { return Ok(()) };
        let msg = frame?;
        match &msg {
            Message::Text(text) => {
                if let Some((event, id, detail)) = requests.observe(from_client, text) {
                    if report(pane, event, id, detail).is_err() {
                        eprintln!("gridspace: could not report this Codex thread to the pane");
                    }
                }
            }
            Message::Close(_) => return Ok(()),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => {}
        }
        if from_client {
            server.send(msg).await?;
        } else {
            ui.send(msg).await?;
        }
    }
}

fn report(pane: u64, event: &str, id: &str, detail: Option<String>) -> Result<()> {
    let pipe = env::var("GRIDSPACE_PIPE")?;
    let mut msg = json!({"event":event,"pane":pane,"session_id":id,"agent":"codex"});
    if let Some(text) = detail {
        msg[if event == "CodexApproval" { "message" } else { "prompt" }] = text.into();
    }
    for _ in 0..25 {
        match fs::OpenOptions::new().write(true).open(&pipe) {
            Ok(mut f) => return Ok(writeln!(f, "{msg}")?),
            Err(e) if e.raw_os_error() == Some(231) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    }
    Err("gridspace hook pipe busy".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_preserves_options_and_overrides_the_server_folder() {
        let args = |a: &[&str]| {
            client_args(
                a.iter().map(|s| s.to_string()).collect(),
                "unix://socket",
                Path::new("my folder"),
            )
        };
        assert_eq!(
            args(&["--yolo", "one prompt", "--no-daemon"]),
            ["--yolo", "one prompt", "--remote", "unix://socket", "--cd", "my folder"]
        );
        assert_eq!(
            args(&["resume", "--no-daemon", "thread"]),
            ["resume", "--remote", "unix://socket", "--cd", "my folder", "thread"]
        );
        for cd in ["--cd=custom", "-Ccustom"] {
            assert_eq!(args(&[cd, "--no-daemon"]), [cd, "--remote", "unix://socket"]);
        }
    }

    #[test]
    fn matching_request_ids_are_local_to_each_connection() {
        let (mut a, mut b) = (Requests::default(), Requests::default());
        let request = r#"{"method":"thread/start","id":1,"params":{"ephemeral":false}}"#;
        let response = r#"{"id":1,"result":{"thread":{"id":"a"}}}"#;
        assert!(b.observe(false, response).is_none());
        a.observe(true, request);
        b.observe(true, request);
        assert!(a
            .observe(false, r#"{"id":1,"method":"item/commandExecution/requestApproval"}"#)
            .is_none());
        assert!(a.observe(false, r#"{"id":2,"result":{"thread":{"id":"b"}}}"#).is_none());
        assert_eq!(
            b.observe(false, r#"{"id":1,"result":{"thread":{"id":"b"}}}"#),
            Some(("CodexBind", "b", None))
        );
        assert_eq!(a.observe(false, response), Some(("CodexBind", "a", None)));
        let turn = r#"{"method":"turn/started","params":{"threadId":"a"}}"#;
        assert!(b.observe(false, turn).is_none());
        assert_eq!(a.observe(false, turn), Some(("CodexWorking", "a", None)));
        assert_eq!(
            a.observe(false, r#"{"method":"turn/completed","params":{"threadId":"a"}}"#),
            Some(("CodexDone", "a", None))
        );
    }

    #[test]
    fn prompt_and_approval_survive_hook_timeout_only_on_the_bound_thread() {
        let mut r = Requests {
            thread: Some("a".into()),
            ..Requests::default()
        };
        r.observe(
            true,
            r#"{"method":"turn/start","params":{"threadId":"a","input":[{"type":"text","text":"hi"}]}}"#,
        );
        r.observe(
            true,
            r#"{"method":"turn/start","params":{"threadId":"b","input":[{"type":"text","text":"wrong"}]}}"#,
        );
        let start = r#"{"method":"turn/started","params":{"threadId":"a"}}"#;
        assert_eq!(r.observe(false, start), Some(("CodexWorking", "a", Some("hi".into()))));
        assert_eq!(r.observe(false, start), Some(("CodexWorking", "a", None)));
        let ask = r#"{"id":4,"method":"item/commandExecution/requestApproval","params":{"threadId":"a","command":"Get-Date"}}"#;
        assert_eq!(
            r.observe(false, ask),
            Some((
                "CodexApproval",
                "a",
                Some("Codex needs your permission to run Get-Date".into())
            ))
        );
        r.thread = Some("b".into());
        assert!(r.observe(false, ask).is_none());
    }

    #[test]
    fn resume_and_fork_bind_but_titles_broadcasts_and_errors_do_not() {
        let mut r = Requests::default();
        let response = r#"{"id":"x","result":{"thread":{"id":"real"}}}"#;
        for method in ["thread/resume", "thread/fork"] {
            r.observe(true, &json!({"id":"x","method":method}).to_string());
            assert_eq!(r.observe(false, response), Some(("CodexBind", "real", None)));
        }
        r.observe(
            true,
            r#"{"id":"x","method":"thread/start","params":{"ephemeral":true}}"#,
        );
        assert!(r.observe(false, response).is_none());
        assert!(r
            .observe(
                false,
                r#"{"method":"thread/started","params":{"thread":{"id":"wrong"}}}"#
            )
            .is_none());
        r.observe(true, r#"{"id":"x","method":"thread/start"}"#);
        assert!(r.observe(false, r#"{"id":"x","error":{"code":-1}}"#).is_none());
        assert!(r.observe(false, response).is_none());
    }
}
