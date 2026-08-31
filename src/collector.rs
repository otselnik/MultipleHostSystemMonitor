use std::{
    fs,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use crate::{
    metrics::{
        MetricValues, ProcSnapshot, available_devices, available_interfaces, compute_metrics,
        parse_procfs, parse_zfs_arc_size,
    },
    ssh::{
        AuthMode, AuthOptions, AuthPrompt, AuthReply, SshSession, looks_like_authentication_error,
    },
};

const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(20);
const RECONNECT_DELAY: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct CollectorConfig {
    pub target: String,
    pub is_local: bool,
    pub username: Option<String>,
    pub identity_file: Option<String>,
    pub network_interface: Option<String>,
    pub disk_device: Option<String>,
    pub include_zfs_arc: bool,
}

#[derive(Debug)]
pub enum CollectorEvent {
    Connecting,
    Connected {
        interfaces: Vec<String>,
        devices: Vec<String>,
    },
    AuthenticationRequired(String),
    Unavailable(String),
    AuthPrompt(AuthPrompt),
    Sample(MetricValues),
    Warning(String),
}

enum CollectorCommand {
    Poll,
    Authenticate(AuthOptions),
    UpdateSelection {
        network_interface: Option<String>,
        disk_device: Option<String>,
        include_zfs_arc: bool,
    },
    Stop,
}

pub struct CollectorHandle {
    commands: Sender<CollectorCommand>,
    events: Receiver<CollectorEvent>,
    auth_reply: Arc<Mutex<Option<Sender<AuthReply>>>>,
}

impl CollectorHandle {
    pub fn start(config: CollectorConfig, prompt_immediately: bool) -> Self {
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let auth_reply = Arc::new(Mutex::new(None));
        let thread_auth_reply = Arc::clone(&auth_reply);
        thread::spawn(move || {
            run_collector(
                config,
                prompt_immediately,
                command_rx,
                event_tx,
                thread_auth_reply,
            )
        });
        Self {
            commands: command_tx,
            events: event_rx,
            auth_reply,
        }
    }

    pub fn poll(&self) {
        let _ = self.commands.send(CollectorCommand::Poll);
    }

    pub fn authenticate(&self, options: AuthOptions) {
        let _ = self.commands.send(CollectorCommand::Authenticate(options));
    }

    pub fn update_selection(
        &self,
        network_interface: Option<String>,
        disk_device: Option<String>,
        include_zfs_arc: bool,
    ) {
        let _ = self.commands.send(CollectorCommand::UpdateSelection {
            network_interface,
            disk_device,
            include_zfs_arc,
        });
    }

    pub fn reply_to_authentication(&self, reply: AuthReply) -> bool {
        self.auth_reply
            .lock()
            .expect("authentication reply lock poisoned")
            .as_ref()
            .is_some_and(|sender| sender.send(reply).is_ok())
    }

    pub fn try_next(&self) -> Option<CollectorEvent> {
        self.events.try_recv().ok()
    }
}

impl Drop for CollectorHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(CollectorCommand::Stop);
        if let Some(reply) = self
            .auth_reply
            .lock()
            .expect("authentication reply lock poisoned")
            .as_ref()
        {
            let _ = reply.send(AuthReply {
                value: String::new(),
                remember: false,
            });
        }
    }
}

struct ActiveCollector {
    previous: ProcSnapshot,
    previous_at: Instant,
    ssh: Option<SshSession>,
}

fn run_collector(
    mut config: CollectorConfig,
    prompt_immediately: bool,
    commands: Receiver<CollectorCommand>,
    events: Sender<CollectorEvent>,
    auth_reply: Arc<Mutex<Option<Sender<AuthReply>>>>,
) {
    let mut active = connect(
        &config,
        if prompt_immediately {
            AuthMode::Prompt
        } else {
            AuthMode::StoredOnly
        },
        &events,
        Arc::clone(&auth_reply),
    );
    let reconnect_mode = AuthMode::StoredOnly;
    let mut next_reconnect = Instant::now() + RECONNECT_DELAY;

    loop {
        match commands.recv_timeout(Duration::from_millis(500)) {
            Ok(CollectorCommand::Poll) => {
                if let Some(collector) = active.as_mut()
                    && let Err(error) = sample(collector, &config, &events)
                {
                    report_failure(&events, &error);
                    active = None;
                    next_reconnect = Instant::now() + RECONNECT_DELAY;
                }
            }
            Ok(CollectorCommand::Authenticate(options)) => {
                config.username = options.username;
                config.identity_file = options.identity_file;
                active = connect(&config, AuthMode::Prompt, &events, Arc::clone(&auth_reply));
                next_reconnect = Instant::now() + RECONNECT_DELAY;
            }
            Ok(CollectorCommand::UpdateSelection {
                network_interface,
                disk_device,
                include_zfs_arc,
            }) => {
                config.network_interface = network_interface;
                config.disk_device = disk_device;
                config.include_zfs_arc = include_zfs_arc;
            }
            Ok(CollectorCommand::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if active.is_none() && Instant::now() >= next_reconnect {
                    active = connect(&config, reconnect_mode, &events, Arc::clone(&auth_reply));
                    next_reconnect = Instant::now() + RECONNECT_DELAY;
                }
            }
        }
    }
}

fn connect(
    config: &CollectorConfig,
    auth_mode: AuthMode,
    events: &Sender<CollectorEvent>,
    auth_reply: Arc<Mutex<Option<Sender<AuthReply>>>>,
) -> Option<ActiveCollector> {
    let _ = events.send(CollectorEvent::Connecting);
    let now = Instant::now();
    let result = if config.is_local {
        read_local_snapshot().map(|snapshot| (snapshot, None))
    } else {
        let prompt_events = events.clone();
        let callback = Arc::new(move |prompt| {
            let _ = prompt_events.send(CollectorEvent::AuthPrompt(prompt));
        });
        let options = AuthOptions {
            username: config.username.clone(),
            identity_file: config.identity_file.clone(),
        };
        SshSession::spawn(&config.target, &options, auth_mode, callback, auth_reply).and_then(
            |mut ssh| match ssh.request_snapshot(if auth_mode == AuthMode::Prompt {
                Duration::from_secs(300)
            } else {
                SNAPSHOT_TIMEOUT
            }) {
                Ok(frame) => parse_frame(&frame).map(|snapshot| (snapshot, Some(ssh))),
                Err(error) => Err(format!("{error}; {}", ssh.failure_text())),
            },
        )
    };

    match result {
        Ok((snapshot, mut ssh)) => {
            let _ = events.send(CollectorEvent::Connected {
                interfaces: available_interfaces(&snapshot),
                devices: available_devices(&snapshot),
            });
            if let Some(ssh) = ssh.as_mut() {
                for warning in ssh.store_remembered_secrets() {
                    let _ = events.send(CollectorEvent::Warning(warning));
                }
            }
            Some(ActiveCollector {
                previous: snapshot,
                previous_at: now,
                ssh,
            })
        }
        Err(error) => {
            report_failure(events, &error);
            None
        }
    }
}

fn sample(
    active: &mut ActiveCollector,
    config: &CollectorConfig,
    events: &Sender<CollectorEvent>,
) -> Result<(), String> {
    let current = match active.ssh.as_mut() {
        Some(ssh) => ssh
            .request_snapshot(SNAPSHOT_TIMEOUT)
            .and_then(|frame| parse_frame(&frame))
            .map_err(|error| format!("{error}; {}", ssh.failure_text()))?,
        None => read_local_snapshot()?,
    };
    let now = Instant::now();
    let values = compute_metrics(
        &active.previous,
        &current,
        now.duration_since(active.previous_at).as_secs_f64(),
        config.network_interface.as_deref(),
        config.disk_device.as_deref(),
        config.include_zfs_arc,
    );
    active.previous = current;
    active.previous_at = now;
    events
        .send(CollectorEvent::Sample(values))
        .map_err(|_| "collector UI disconnected".to_owned())
}

fn read_local_snapshot() -> Result<ProcSnapshot, String> {
    let read = |path: &str| {
        fs::read_to_string(path).map_err(|error| format!("failed to read {path}: {error}"))
    };
    let mut snapshot = parse_procfs(
        &read("/proc/stat")?,
        &read("/proc/meminfo")?,
        &read("/proc/net/dev")?,
        &read("/proc/diskstats")?,
    )?;
    snapshot.zfs_arc_size_bytes = fs::read_to_string("/proc/spl/kstat/zfs/arcstats")
        .ok()
        .and_then(|arcstats| parse_zfs_arc_size(&arcstats));
    Ok(snapshot)
}

fn parse_frame(frame: &crate::ssh::FrameData) -> Result<ProcSnapshot, String> {
    let mut snapshot = parse_procfs(
        &frame.stat,
        &frame.meminfo,
        &frame.net_dev,
        &frame.diskstats,
    )?;
    snapshot.zfs_arc_size_bytes = parse_zfs_arc_size(&frame.zfs_arcstats);
    Ok(snapshot)
}

fn report_failure(events: &Sender<CollectorEvent>, error: &str) {
    let event = if looks_like_authentication_error(error) {
        CollectorEvent::AuthenticationRequired(error.to_owned())
    } else {
        CollectorEvent::Unavailable(error.to_owned())
    };
    let _ = events.send(event);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_collector_completes_capability_check_and_emits_sample() {
        let collector = CollectorHandle::start(
            CollectorConfig {
                target: "local".to_owned(),
                is_local: true,
                username: None,
                identity_file: None,
                network_interface: None,
                disk_device: None,
                include_zfs_arc: true,
            },
            false,
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut connected = false;
        while Instant::now() < deadline {
            if matches!(collector.try_next(), Some(CollectorEvent::Connected { .. })) {
                connected = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(connected, "local collector did not validate /proc files");

        collector.poll();
        let mut sampled = false;
        while Instant::now() < deadline {
            if matches!(collector.try_next(), Some(CollectorEvent::Sample(_))) {
                sampled = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(sampled, "local collector did not emit a counter delta");
    }
}
