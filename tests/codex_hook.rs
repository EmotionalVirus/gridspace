//! The built gridspace-hook.exe in `--codex` mode, run the way Codex runs it:
//! the whole hook input on stdin, then end of input; stdout and the exit code
//! are read as the hook's answer.

use std::io::{Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const EXE: &str = env!("CARGO_BIN_EXE_gridspace-hook");

/// Runs `gridspace-hook --codex` with `input` and only the given GRIDSPACE_*
/// variables. Also returns whether all of the input was written.
fn run(input: &[u8], env: &[(&str, &str)]) -> (Output, std::io::Result<()>) {
    let mut c = Command::new(EXE);
    c.arg("--codex");
    feed(c, input, env)
}

/// The same through `%COMSPEC% /C <command>`, exactly as Codex 0.143.0 starts
/// a hook on Windows (the whole hooks.json command as one argument).
fn run_like_codex(input: &[u8], env: &[(&str, &str)]) -> (Output, std::io::Result<()>) {
    let mut c = Command::new(std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into()));
    c.arg("/C").arg(format!("{EXE} --codex"));
    feed(c, input, env)
}

fn feed(mut c: Command, input: &[u8], env: &[(&str, &str)]) -> (Output, std::io::Result<()>) {
    c.env_remove("GRIDSPACE_PANE")
        .env_remove("GRIDSPACE_PIPE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    let mut child = c.spawn().expect("gridspace-hook starts");
    let mut stdin = child.stdin.take().unwrap();
    let data = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&data)); // dropped after: end of input
    let out = child.wait_with_output().unwrap();
    (out, writer.join().unwrap())
}

fn assert_silent_success(out: &Output, written: &std::io::Result<()>) {
    assert!(written.is_ok(), "the hook stopped reading its input: {written:?}");
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty(), "stdout: {:?}", String::from_utf8_lossy(&out.stdout));
    assert!(out.stderr.is_empty(), "stderr: {:?}", String::from_utf8_lossy(&out.stderr));
}

/// A Stop input padded to `size` bytes, bigger than any pipe buffer.
fn big_stop(size: usize) -> Vec<u8> {
    let head = br#"{"hook_event_name":"Stop","session_id":"s","pad":""#;
    let mut v = head.to_vec();
    v.resize(size - 2, b'x');
    v.extend_from_slice(br#""}"#);
    v
}

#[test]
fn outside_gridspace_it_reads_everything_and_says_nothing() {
    // 8 MB: past the 4 MB the hook keeps, so the rest must be drained too.
    let (out, written) = run(&big_stop(8 * 1024 * 1024), &[]);
    assert_silent_success(&out, &written);
    let (out, written) = run(&vec![0xffu8; 3 * 1024 * 1024], &[]);
    assert_silent_success(&out, &written);
    let (out, written) = run(b"", &[]);
    assert_silent_success(&out, &written);
}

#[test]
fn a_gone_app_or_bad_pane_is_silent() {
    let stop = br#"{"hook_event_name":"Stop","session_id":"s"}"#;
    let gone = [("GRIDSPACE_PANE", "4"), ("GRIDSPACE_PIPE", r"\\.\pipe\gridspace-test-no-such-pipe")];
    let (out, written) = run(stop, &gone);
    assert_silent_success(&out, &written);
    let (out, written) = run(&big_stop(6 * 1024 * 1024), &gone);
    assert_silent_success(&out, &written);
    let bad = [("GRIDSPACE_PANE", "not-a-number"), ("GRIDSPACE_PIPE", r"\\.\pipe\gridspace-test-no-such-pipe")];
    let (out, written) = run(stop, &bad);
    assert_silent_success(&out, &written);
}

/// A one-instance inbound pipe; every client's bytes arrive as one message.
fn pipe_server(name: &str) -> mpsc::Receiver<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_size: u32,
            in_size: u32,
            timeout_ms: u32,
            security: *mut std::ffi::c_void,
        ) -> *mut std::ffi::c_void;
        fn ConnectNamedPipe(pipe: *mut std::ffi::c_void, overlapped: *mut std::ffi::c_void) -> i32;
        fn DisconnectNamedPipe(pipe: *mut std::ffi::c_void) -> i32;
    }
    const PIPE_ACCESS_INBOUND: u32 = 1;
    const ERROR_PIPE_CONNECTED: i32 = 535;
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: `wide` is NUL-terminated; the handle is owned by the File below.
    let h = unsafe { CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_INBOUND, 0, 1, 0, 65536, 0, std::ptr::null_mut()) };
    assert_ne!(h as isize, -1, "pipe created");
    let file = unsafe { std::fs::File::from_raw_handle(h) };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        let h = file.as_raw_handle();
        // SAFETY: `h` is the live pipe handle `file` owns.
        if unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } == 0
            && std::io::Error::last_os_error().raw_os_error() != Some(ERROR_PIPE_CONNECTED)
        {
            return;
        }
        let mut got = String::new();
        let _ = (&file).read_to_string(&mut got);
        unsafe { DisconnectNamedPipe(h) };
        if tx.send(got).is_err() {
            return;
        }
    });
    rx
}

#[test]
fn in_a_pane_each_event_reaches_the_app_and_nothing_is_printed() {
    let pipe = format!(r"\\.\pipe\gridspace-codex-test-{}", std::process::id());
    let got = pipe_server(&pipe);
    let env = [("GRIDSPACE_PANE", "6"), ("GRIDSPACE_PIPE", pipe.as_str())];
    let base = r#""session_id":"th-9","turn_id":"t","transcript_path":null,"cwd":"C:\\work","model":"gpt-5.5","permission_mode":"default""#;
    let cases = [
        (r#""hook_event_name":"SessionStart","source":"startup""#, "SessionStart"),
        (r#""hook_event_name":"UserPromptSubmit","prompt":"fix it""#, "UserPromptSubmit"),
        (r#""hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"cargo test"}"#, "Notification"),
        (r#""hook_event_name":"Stop","stop_hook_active":false,"last_assistant_message":"done""#, "Stop"),
    ];
    for (fields, event) in cases {
        let input = format!("{{{base},{fields}}}");
        let (out, written) = run(input.as_bytes(), &env);
        assert_silent_success(&out, &written);
        let line = got.recv_timeout(Duration::from_secs(5)).expect("the app got a line");
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1, "{line:?}");
        let v: serde_json::Value = serde_json::from_str(line.trim_end()).unwrap();
        assert_eq!(v["pane"], 6, "{line}");
        assert_eq!(v["event"], event, "{line}");
        assert_eq!(v["agent"], "codex", "{line}");
        assert_eq!(v["session_id"], "th-9", "{line}");
        if event == "Notification" {
            assert_eq!(v["notification_type"], "permission_prompt");
            assert_eq!(v["message"], "Codex needs your permission to use Bash: cargo test");
        }
    }

    // Through cmd /C, as Codex runs the hooks.json command.
    assert!(EXE.contains('\\') && !EXE.contains(' '), "test exe path must be cmd-safe: {EXE}");
    let (out, written) = run_like_codex(format!("{{{base},{}}}", cases[3].0).as_bytes(), &env);
    assert_silent_success(&out, &written);
    let line = got.recv_timeout(Duration::from_secs(5)).expect("the app got a line via cmd /C");
    assert!(line.contains(r#""event":"Stop""#) && line.contains(r#""agent":"codex""#), "{line}");
    let (out, written) = run_like_codex(&big_stop(8 * 1024 * 1024), &[]);
    assert_silent_success(&out, &written);

    // Unknown events and garbage send nothing, still silently.
    for input in [format!("{{{base},\"hook_event_name\":\"PreToolUse\",\"tool_name\":\"Bash\"}}"), "not json {".into()] {
        let (out, written) = run(input.as_bytes(), &env);
        assert_silent_success(&out, &written);
        assert!(got.recv_timeout(Duration::from_millis(300)).is_err(), "nothing sent for {input}");
    }
}

#[test]
fn hooks_json_flag_prints_the_file() {
    let exe = r"C:\Users\a\AppData\Local\Programs\gridspace\gridspace-hook.exe";
    let out = Command::new(EXE).args(["--codex-hooks-json", exe]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["hooks"]["PermissionRequest"][0]["hooks"][0]["command"], format!("{exe} --codex"));

    // A path cmd.exe cannot take bare, with no 8.3 name (it does not exist): refused.
    let out = Command::new(EXE).args(["--codex-hooks-json", r"C:\No Such Dir\gridspace-hook.exe"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    assert!(!out.stderr.is_empty());
}
