use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{
    collector::{CollectorConfig, CollectorEvent, CollectorHandle},
    ssh::{AuthOptions, AuthPrompt, AuthReply},
};

pub const MAX_HOSTS: usize = 10;
pub const HOSTS_PER_PAGE: usize = 6;
pub const MAX_HISTORY_POINTS: usize = 3600;
pub const SAMPLE_INTERVALS: [u64; 8] = [1, 2, 3, 5, 10, 15, 30, 60];
pub const PERSISTED_STATE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
pub enum MetricKind {
    Cpu,
    Memory,
    Network,
    Disk,
}

impl MetricKind {
    pub const ALL: [Self; 4] = [Self::Cpu, Self::Memory, Self::Network, Self::Disk];

    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Cpu => "metric.cpu",
            Self::Memory => "metric.memory",
            Self::Network => "metric.network",
            Self::Disk => "metric.disk",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LanguagePreference {
    System,
    English,
    Russian,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedHost {
    pub id: u64,
    pub name: String,
    pub target: String,
    pub is_local: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub network_interface: Option<String>,
    #[serde(default)]
    pub disk_device: Option<String>,
    #[serde(default = "default_true")]
    pub include_zfs_arc: bool,
}

impl PersistedHost {
    pub fn collector_config(&self) -> CollectorConfig {
        CollectorConfig {
            target: self.target.clone(),
            is_local: self.is_local,
            username: self.username.clone(),
            identity_file: self.identity_file.clone(),
            network_interface: self.network_interface.clone(),
            disk_device: self.disk_device.clone(),
            include_zfs_arc: self.include_zfs_arc,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub version: u32,
    pub hosts: Vec<PersistedHost>,
    pub sample_interval: u64,
    pub language: LanguagePreference,
    pub theme: ThemePreference,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            version: PERSISTED_STATE_VERSION,
            hosts: vec![PersistedHost {
                id: 1,
                name: "This computer".to_owned(),
                target: "local".to_owned(),
                is_local: true,
                username: None,
                identity_file: None,
                network_interface: None,
                disk_device: None,
                include_zfs_arc: true,
            }],
            sample_interval: 1,
            language: LanguagePreference::System,
            theme: ThemePreference::System,
        }
    }
}

impl PersistedState {
    pub fn migrate(mut self) -> Self {
        if self.version == 0 {
            self.hosts.retain(|host| !is_legacy_demo_host(host));
        }
        self.version = PERSISTED_STATE_VERSION;
        self
    }
}

fn is_legacy_demo_host(host: &PersistedHost) -> bool {
    !host.is_local
        && matches!(
            (host.name.as_str(), host.target.as_str()),
            ("build-01", "builder@example.net")
                | ("db-primary", "db@example.net")
                | ("edge-gateway", "edge@example.net")
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connected,
    AuthenticationRequired,
    Connecting,
    Unavailable,
}

#[derive(Clone, Debug)]
pub struct MetricSample {
    pub timestamp: f64,
    pub cpu: f64,
    pub cpu_cores: Vec<f64>,
    pub memory_used: f64,
    pub memory_cache: f64,
    pub memory_zfs_arc: Option<f64>,
    pub memory_zfs_arc_bytes: Option<u64>,
    pub network_rx: f64,
    pub network_tx: f64,
    pub disk_read: f64,
    pub disk_write: f64,
    pub disk_iops: f64,
    pub disk_utilisation: f64,
}

pub struct HostRuntime {
    pub definition: PersistedHost,
    pub status: ConnectionStatus,
    pub history: VecDeque<MetricSample>,
    pub interfaces: Vec<String>,
    pub devices: Vec<String>,
    pub active_interface: String,
    pub active_device: String,
    pub last_error: Option<String>,
    collector: CollectorHandle,
    last_poll: Instant,
    poll_pending: bool,
}

impl HostRuntime {
    pub fn new(definition: PersistedHost) -> Self {
        let collector = CollectorHandle::start(definition.collector_config(), false);
        Self::from_collector(definition, collector, ConnectionStatus::Connecting)
    }

    pub fn from_tested_collector(
        definition: PersistedHost,
        collector: CollectorHandle,
        interfaces: Vec<String>,
        devices: Vec<String>,
    ) -> Self {
        let mut runtime = Self::from_collector(definition, collector, ConnectionStatus::Connected);
        runtime.interfaces = interfaces;
        runtime.devices = devices;
        runtime
    }

    fn from_collector(
        definition: PersistedHost,
        collector: CollectorHandle,
        status: ConnectionStatus,
    ) -> Self {
        Self {
            definition,
            status,
            history: VecDeque::with_capacity(MAX_HISTORY_POINTS),
            interfaces: Vec::new(),
            devices: Vec::new(),
            active_interface: "-".to_owned(),
            active_device: "-".to_owned(),
            last_error: None,
            collector,
            last_poll: Instant::now(),
            poll_pending: false,
        }
    }

    pub fn poll_if_due(&mut self, sample_interval: u64) {
        if self.status == ConnectionStatus::Connected
            && !self.poll_pending
            && self.last_poll.elapsed() >= Duration::from_secs(sample_interval)
        {
            self.collector.poll();
            self.last_poll = Instant::now();
            self.poll_pending = true;
        }
    }

    pub fn drain_events(&mut self, timestamp: f64) -> Vec<AuthPrompt> {
        let mut prompts = Vec::new();
        while let Some(event) = self.collector.try_next() {
            match event {
                CollectorEvent::Connecting => self.status = ConnectionStatus::Connecting,
                CollectorEvent::Connected {
                    interfaces,
                    devices,
                } => {
                    self.status = ConnectionStatus::Connected;
                    self.poll_pending = false;
                    self.interfaces = interfaces;
                    self.devices = devices;
                    self.last_error = None;
                    self.last_poll = Instant::now();
                }
                CollectorEvent::AuthenticationRequired(error) => {
                    self.status = ConnectionStatus::AuthenticationRequired;
                    self.poll_pending = false;
                    self.last_error = Some(error);
                }
                CollectorEvent::Unavailable(error) => {
                    self.status = ConnectionStatus::Unavailable;
                    self.poll_pending = false;
                    self.last_error = Some(error);
                }
                CollectorEvent::AuthPrompt(prompt) => prompts.push(prompt),
                CollectorEvent::Warning(warning) => self.last_error = Some(warning),
                CollectorEvent::Sample(values) => {
                    self.poll_pending = false;
                    self.active_interface = values.network_interface;
                    self.active_device = values.disk_device;
                    self.interfaces = values.interfaces;
                    self.devices = values.devices;
                    self.history.push_back(MetricSample {
                        timestamp,
                        cpu: values.cpu,
                        cpu_cores: values.cpu_cores,
                        memory_used: values.memory_used,
                        memory_cache: values.memory_cache,
                        memory_zfs_arc: values.memory_zfs_arc,
                        memory_zfs_arc_bytes: values.memory_zfs_arc_bytes,
                        network_rx: values.network_rx,
                        network_tx: values.network_tx,
                        disk_read: values.disk_read,
                        disk_write: values.disk_write,
                        disk_iops: values.disk_iops,
                        disk_utilisation: values.disk_utilisation,
                    });
                    if self.history.len() > MAX_HISTORY_POINTS {
                        self.history.pop_front();
                    }
                }
            }
        }
        prompts
    }

    pub fn authenticate(&mut self) {
        self.status = ConnectionStatus::Connecting;
        self.collector.authenticate(AuthOptions {
            username: self.definition.username.clone(),
            identity_file: self.definition.identity_file.clone(),
        });
    }

    pub fn reply_to_authentication(&self, reply: AuthReply) -> bool {
        self.collector.reply_to_authentication(reply)
    }

    pub fn update_selection(&self) {
        self.collector.update_selection(
            self.definition.network_interface.clone(),
            self.definition.disk_device.clone(),
            self.definition.include_zfs_arc,
        );
    }

    pub fn latest(&self) -> Option<&MetricSample> {
        self.history.back()
    }
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(id: u64, name: &str, target: &str) -> PersistedHost {
        PersistedHost {
            id,
            name: name.to_owned(),
            target: target.to_owned(),
            is_local: false,
            username: None,
            identity_file: None,
            network_interface: None,
            disk_device: None,
            include_zfs_arc: true,
        }
    }

    #[test]
    fn migration_removes_only_exact_prototype_hosts() {
        let mut state = PersistedState {
            version: 0,
            ..Default::default()
        };
        state
            .hosts
            .push(remote(2, "build-01", "builder@example.net"));
        state.hosts.push(remote(3, "production", "db@example.net"));
        state
            .hosts
            .push(remote(4, "db-primary", "real-db.example.net"));
        let migrated = state.migrate();
        assert_eq!(migrated.version, PERSISTED_STATE_VERSION);
        assert_eq!(migrated.hosts.len(), 3);
        assert!(migrated.hosts.iter().any(|host| host.is_local));
        assert!(migrated.hosts.iter().any(|host| host.name == "production"));
        assert!(migrated.hosts.iter().any(|host| host.name == "db-primary"));
    }
}
