use std::{
    collections::HashSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::secret;

const REMOTE_COLLECTOR_COMMAND: &str = "exec /bin/sh -c 'while IFS= read -r token; do printf \"__MHPM_BEGIN__\\n__MHPM_STAT__\\n\"; cat /proc/stat || exit 90; printf \"__MHPM_MEMINFO__\\n\"; cat /proc/meminfo || exit 91; printf \"__MHPM_NETDEV__\\n\"; cat /proc/net/dev || exit 92; printf \"__MHPM_DISKSTATS__\\n\"; cat /proc/diskstats || exit 93; printf \"__MHPM_ZFS_ARCSTATS__\\n\"; if [ -r /proc/spl/kstat/zfs/arcstats ]; then cat /proc/spl/kstat/zfs/arcstats; fi; printf \"__MHPM_END__\\n\"; done'";

static SOCKET_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Default)]
pub struct AuthOptions {
    pub username: Option<String>,
    pub identity_file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    StoredOnly,
    Prompt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptKind {
    HostConfirmation,
    Password,
    Passphrase,
    Other,
}

#[derive(Clone, Debug)]
pub struct AuthPrompt {
    pub text: String,
    pub kind: PromptKind,
}

#[derive(Clone, Debug)]
pub struct AuthReply {
    pub value: String,
    pub remember: bool,
}

#[derive(Clone, Debug)]
struct PendingSecret {
    account: String,
    kind: String,
    value: String,
}

#[derive(Clone, Debug, Default)]
pub struct FrameData {
    pub stat: String,
    pub meminfo: String,
    pub net_dev: String,
    pub diskstats: String,
    pub zfs_arcstats: String,
}

pub struct SshSession {
    child: Child,
    input: ChildStdin,
    frames: Receiver<Result<FrameData, String>>,
    stderr: Arc<Mutex<Vec<String>>>,
    broker: Option<AskpassBroker>,
}

impl SshSession {
    pub fn spawn(
        target: &str,
        options: &AuthOptions,
        mode: AuthMode,
        prompt_callback: Arc<dyn Fn(AuthPrompt) + Send + Sync>,
        reply_slot: Arc<Mutex<Option<Sender<AuthReply>>>>,
    ) -> Result<Self, String> {
        if target.trim().is_empty() || target.starts_with('-') {
            return Err("invalid SSH target".to_owned());
        }

        let mut command = Command::new("ssh");
        command.args([
            "-T",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=2",
        ]);
        command.args([
            "-o",
            "BatchMode=no",
            "-o",
            if mode == AuthMode::Prompt {
                "NumberOfPasswordPrompts=2"
            } else {
                "NumberOfPasswordPrompts=1"
            },
        ]);
        if let Some(username) = options
            .username
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            command.args(["-l", username]);
        }
        if let Some(identity) = options
            .identity_file
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            command.args(["-i", identity]);
        }

        let account = secret_account(target, options.identity_file.as_deref());
        let broker = AskpassBroker::new(
            account,
            mode == AuthMode::Prompt,
            prompt_callback,
            reply_slot,
        )?;
        command.env("SSH_ASKPASS", current_executable()?);
        command.env("SSH_ASKPASS_REQUIRE", "force");
        command.env("MHPM_ASKPASS_SOCKET", broker.socket_path());
        if std::env::var_os("DISPLAY").is_none() {
            command.env("DISPLAY", "multihost-monitor");
        }
        let mut broker = Some(broker);

        command
            .arg(target)
            .arg(REMOTE_COLLECTOR_COMMAND)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| format!("failed to start system OpenSSH client: {error}"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open OpenSSH input".to_owned())?;
        let output = child
            .stdout
            .take()
            .ok_or_else(|| "failed to open OpenSSH output".to_owned())?;
        let error_output = child
            .stderr
            .take()
            .ok_or_else(|| "failed to open OpenSSH error output".to_owned())?;
        let (frame_tx, frames) = mpsc::channel();
        thread::spawn(move || read_frames(output, frame_tx));
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let stderr_writer = Arc::clone(&stderr);
        thread::spawn(move || {
            for line in BufReader::new(error_output).lines().map_while(Result::ok) {
                let mut messages = stderr_writer.lock().expect("SSH stderr lock poisoned");
                messages.push(line);
                if messages.len() > 30 {
                    messages.remove(0);
                }
            }
        });

        Ok(Self {
            child,
            input,
            frames,
            stderr,
            broker: broker.take(),
        })
    }

    pub fn request_snapshot(&mut self, timeout: Duration) -> Result<FrameData, String> {
        self.input
            .write_all(b"sample\n")
            .and_then(|()| self.input.flush())
            .map_err(|error| self.with_stderr(format!("OpenSSH session closed: {error}")))?;
        self.frames
            .recv_timeout(timeout)
            .map_err(|error| {
                self.with_stderr(format!("timed out reading remote /proc data: {error}"))
            })?
            .map_err(|error| self.with_stderr(error))
    }

    pub fn store_remembered_secrets(&mut self) -> Vec<String> {
        let Some(broker) = self.broker.as_mut() else {
            return Vec::new();
        };
        broker
            .take_pending_secrets()
            .into_iter()
            .filter_map(|entry| secret::store(&entry.account, &entry.kind, &entry.value).err())
            .collect()
    }

    pub fn failure_text(&mut self) -> String {
        let mut status = self.child.try_wait().ok().flatten();
        for _ in 0..10 {
            if !self
                .stderr
                .lock()
                .expect("SSH stderr lock poisoned")
                .is_empty()
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            status = self.child.try_wait().ok().flatten().or(status);
        }
        let prefix = status
            .map(|status| format!("OpenSSH exited with {status}"))
            .unwrap_or_else(|| "OpenSSH connection failed".to_owned());
        self.with_stderr(prefix)
    }

    fn with_stderr(&self, prefix: String) -> String {
        let stderr = self.stderr.lock().expect("SSH stderr lock poisoned");
        if stderr.is_empty() {
            prefix
        } else {
            format!("{prefix}: {}", stderr.join(" | "))
        }
    }
}

impl Drop for SshSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn looks_like_authentication_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "permission denied",
        "host key verification failed",
        "no more authentication methods",
        "authentication failed",
        "read_passphrase",
    ]
    .iter()
    .any(|needle| error.contains(needle))
}

#[derive(Serialize, Deserialize)]
struct AskpassRequest {
    prompt: String,
}

struct AskpassBroker {
    socket_path: PathBuf,
    directory: PathBuf,
    alive: Arc<AtomicBool>,
    reply: Sender<AuthReply>,
    pending: Arc<Mutex<Vec<PendingSecret>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl AskpassBroker {
    fn new(
        account: String,
        allow_prompt: bool,
        callback: Arc<dyn Fn(AuthPrompt) + Send + Sync>,
        reply_slot: Arc<Mutex<Option<Sender<AuthReply>>>>,
    ) -> Result<Self, String> {
        let sequence = SOCKET_COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "multihost-monitor-{}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&directory)
            .map_err(|error| format!("failed to create private askpass directory: {error}"))?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("failed to protect askpass directory: {error}"))?;
        let socket_path = directory.join("askpass.sock");
        let listener = UnixListener::bind(&socket_path)
            .map_err(|error| format!("failed to create private askpass socket: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("failed to configure askpass socket: {error}"))?;
        let alive = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(Mutex::new(Vec::new()));
        let (reply, replies) = mpsc::channel();
        *reply_slot.lock().expect("askpass reply lock poisoned") = Some(reply.clone());
        let thread_alive = Arc::clone(&alive);
        let thread_pending = Arc::clone(&pending);
        let thread = thread::spawn(move || {
            let mut used_stored = HashSet::new();
            while thread_alive.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let Ok(request) = read_askpass_request(&mut stream) else {
                            continue;
                        };
                        let kind = classify_prompt(&request.prompt);
                        let secret_kind = match kind {
                            PromptKind::Password => Some("password"),
                            PromptKind::Passphrase => Some("passphrase"),
                            _ => None,
                        };
                        let prompt_account = prompt_secret_account(&account, kind, &request.prompt);
                        let stored_key =
                            secret_kind.map(|kind| format!("{prompt_account}\0{kind}"));
                        let stored = stored_key.as_ref().and_then(|key| {
                            if used_stored.insert(key.clone()) {
                                let kind = secret_kind.expect("kind exists");
                                if allow_prompt {
                                    secret::lookup(&prompt_account, kind)
                                } else {
                                    secret::lookup_unlocked(&prompt_account, kind)
                                }
                            } else {
                                None
                            }
                        });
                        let response = if let Some(value) = stored {
                            AuthReply {
                                value,
                                remember: false,
                            }
                        } else if !allow_prompt {
                            AuthReply {
                                value: String::new(),
                                remember: false,
                            }
                        } else {
                            callback(AuthPrompt {
                                text: request.prompt,
                                kind,
                            });
                            replies.recv().unwrap_or(AuthReply {
                                value: String::new(),
                                remember: false,
                            })
                        };
                        if response.remember
                            && let Some(kind) = secret_kind
                            && !response.value.is_empty()
                        {
                            thread_pending
                                .lock()
                                .expect("pending secret lock poisoned")
                                .push(PendingSecret {
                                    account: prompt_account,
                                    kind: kind.to_owned(),
                                    value: response.value.clone(),
                                });
                        }
                        let _ = stream.write_all(response.value.as_bytes());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            socket_path,
            directory,
            alive,
            reply,
            pending,
            thread: Some(thread),
        })
    }

    fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    fn take_pending_secrets(&mut self) -> Vec<PendingSecret> {
        std::mem::take(&mut *self.pending.lock().expect("pending secret lock poisoned"))
    }
}

impl Drop for AskpassBroker {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        let _ = self.reply.send(AuthReply {
            value: String::new(),
            remember: false,
        });
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.socket_path);
        let _ = fs::remove_dir(&self.directory);
    }
}

fn classify_prompt(prompt: &str) -> PromptKind {
    let prompt = prompt.to_ascii_lowercase();
    if prompt.contains("are you sure you want to continue connecting") {
        PromptKind::HostConfirmation
    } else if prompt.contains("passphrase") {
        PromptKind::Passphrase
    } else if prompt.contains("password") {
        PromptKind::Password
    } else {
        PromptKind::Other
    }
}

fn secret_account(target: &str, identity: Option<&str>) -> String {
    match identity.filter(|value| !value.is_empty()) {
        Some(identity) => format!("{target}|{identity}"),
        None => target.to_owned(),
    }
}

fn prompt_secret_account(base: &str, kind: PromptKind, prompt: &str) -> String {
    let prompt = prompt.trim();
    match kind {
        PromptKind::Password => prompt
            .strip_suffix("'s password:")
            .map(|value| value.rsplit('\n').next().unwrap_or_default())
            .filter(|value| !value.is_empty())
            .map_or_else(|| base.to_owned(), |value| format!("password:{value}")),
        PromptKind::Passphrase => prompt
            .split_once("key '")
            .and_then(|(_, rest)| rest.split_once('\'').map(|(path, _)| path))
            .filter(|path| !path.is_empty())
            .map_or_else(|| base.to_owned(), |path| format!("key:{path}")),
        _ => base.to_owned(),
    }
}

fn current_executable() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|error| format!("cannot locate askpass helper: {error}"))
}

fn read_askpass_request(stream: &mut UnixStream) -> Result<AskpassRequest, String> {
    let mut request = String::new();
    stream
        .read_to_string(&mut request)
        .map_err(|error| format!("failed to read askpass request: {error}"))?;
    serde_json::from_str(&request).map_err(|error| format!("invalid askpass request: {error}"))
}

pub fn run_askpass_helper() -> Result<(), String> {
    let prompt = std::env::args().nth(1).unwrap_or_default();
    let socket = std::env::var_os("MHPM_ASKPASS_SOCKET")
        .ok_or_else(|| "askpass socket is missing".to_owned())?;
    let mut stream = UnixStream::connect(socket)
        .map_err(|error| format!("failed to contact MultiHost Monitor: {error}"))?;
    serde_json::to_writer(&mut stream, &AskpassRequest { prompt })
        .map_err(|error| format!("failed to send askpass prompt: {error}"))?;
    stream
        .shutdown(std::net::Shutdown::Write)
        .map_err(|error| format!("failed to finish askpass request: {error}"))?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|error| format!("failed to read askpass response: {error}"))?;
    std::io::stdout()
        .write_all(format!("{response}\n").as_bytes())
        .map_err(|error| format!("failed to return askpass response: {error}"))
}

fn read_frames(output: impl Read, sender: Sender<Result<FrameData, String>>) {
    enum Section {
        None,
        Stat,
        Meminfo,
        NetDev,
        Diskstats,
        ZfsArcstats,
    }
    let mut section = Section::None;
    let mut frame = FrameData::default();
    let mut inside = false;
    for line in BufReader::new(output).lines() {
        let Ok(line) = line else {
            let _ = sender.send(Err("failed to read OpenSSH output".to_owned()));
            return;
        };
        match line.as_str() {
            "__MHPM_BEGIN__" => {
                frame = FrameData::default();
                section = Section::None;
                inside = true;
            }
            "__MHPM_STAT__" if inside => section = Section::Stat,
            "__MHPM_MEMINFO__" if inside => section = Section::Meminfo,
            "__MHPM_NETDEV__" if inside => section = Section::NetDev,
            "__MHPM_DISKSTATS__" if inside => section = Section::Diskstats,
            "__MHPM_ZFS_ARCSTATS__" if inside => section = Section::ZfsArcstats,
            "__MHPM_END__" if inside => {
                inside = false;
                section = Section::None;
                if sender.send(Ok(std::mem::take(&mut frame))).is_err() {
                    return;
                }
            }
            _ if inside => {
                let destination = match section {
                    Section::Stat => &mut frame.stat,
                    Section::Meminfo => &mut frame.meminfo,
                    Section::NetDev => &mut frame.net_dev,
                    Section::Diskstats => &mut frame.diskstats,
                    Section::ZfsArcstats => &mut frame.zfs_arcstats,
                    Section::None => continue,
                };
                destination.push_str(&line);
                destination.push('\n');
            }
            _ => {}
        }
    }
    let _ = sender.send(Err(
        "OpenSSH output ended before a complete /proc snapshot".to_owned()
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn classifies_standard_openssh_prompts() {
        assert_eq!(
            classify_prompt("user@host's password:"),
            PromptKind::Password
        );
        assert_eq!(
            classify_prompt("Enter passphrase for key '/tmp/id_ed25519':"),
            PromptKind::Passphrase
        );
        assert_eq!(
            classify_prompt("Are you sure you want to continue connecting (yes/no/[fingerprint])?"),
            PromptKind::HostConfirmation
        );
    }

    #[test]
    fn separates_secrets_for_jump_hosts_and_identity_files() {
        assert_eq!(
            prompt_secret_account("alias", PromptKind::Password, "jump@example's password:"),
            "password:jump@example"
        );
        assert_eq!(
            prompt_secret_account(
                "alias",
                PromptKind::Passphrase,
                "Enter passphrase for key '/tmp/id_ed25519':"
            ),
            "key:/tmp/id_ed25519"
        );
    }

    #[test]
    fn detects_authentication_failures_without_misclassifying_network_errors() {
        assert!(looks_like_authentication_error(
            "Permission denied (publickey)."
        ));
        assert!(looks_like_authentication_error(
            "Host key verification failed."
        ));
        assert!(!looks_like_authentication_error("Connection timed out"));
    }

    #[test]
    fn remote_shell_command_returns_a_complete_proc_frame() {
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(REMOTE_COLLECTOR_COMMAND)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"sample\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let output = String::from_utf8(output.stdout).unwrap();
        assert!(output.contains("__MHPM_BEGIN__\n__MHPM_STAT__\n"));
        assert!(output.contains("__MHPM_MEMINFO__\n"));
        assert!(output.contains("__MHPM_NETDEV__\n"));
        assert!(output.contains("__MHPM_DISKSTATS__\n"));
        assert!(output.contains("__MHPM_ZFS_ARCSTATS__\n"));
        assert!(output.ends_with("__MHPM_END__\n"));
    }

    #[test]
    fn frame_reader_captures_optional_zfs_arcstats() {
        let output = b"__MHPM_BEGIN__\n__MHPM_STAT__\ncpu 1 0 0 1\n__MHPM_MEMINFO__\nMemTotal: 1 kB\n__MHPM_NETDEV__\nlo: 0\n__MHPM_DISKSTATS__\n8 0 sda\n__MHPM_ZFS_ARCSTATS__\nname type data\nsize 4 1234\n__MHPM_END__\n";
        let (sender, receiver) = mpsc::channel();
        read_frames(Cursor::new(output), sender);
        let frame = receiver.recv().unwrap().unwrap();
        assert!(frame.zfs_arcstats.contains("size 4 1234"));
    }
}
