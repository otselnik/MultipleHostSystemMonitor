use std::{collections::VecDeque, time::Instant};

use serde::{Deserialize, Serialize};

pub const MAX_HOSTS: usize = 10;
pub const HOSTS_PER_PAGE: usize = 6;
pub const MAX_HISTORY_POINTS: usize = 3600;
pub const SAMPLE_INTERVALS: [u64; 8] = [1, 2, 3, 5, 10, 15, 30, 60];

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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedState {
    pub hosts: Vec<PersistedHost>,
    pub sample_interval: u64,
    pub language: LanguagePreference,
    pub theme: ThemePreference,
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            hosts: vec![
                PersistedHost {
                    id: 1,
                    name: "This computer".to_owned(),
                    target: "local".to_owned(),
                    is_local: true,
                },
                PersistedHost {
                    id: 2,
                    name: "build-01".to_owned(),
                    target: "builder@example.net".to_owned(),
                    is_local: false,
                },
                PersistedHost {
                    id: 3,
                    name: "db-primary".to_owned(),
                    target: "db@example.net".to_owned(),
                    is_local: false,
                },
                PersistedHost {
                    id: 4,
                    name: "edge-gateway".to_owned(),
                    target: "edge@example.net".to_owned(),
                    is_local: false,
                },
            ],
            sample_interval: 1,
            language: LanguagePreference::System,
            theme: ThemePreference::System,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // The non-connected states are used by the upcoming SSH backend.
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
    phase: f64,
    tick: u64,
    last_update: Instant,
}

impl HostRuntime {
    pub fn new(definition: PersistedHost, sample_interval: u64) -> Self {
        let phase = definition.id as f64 * 0.71;
        let mut history = VecDeque::with_capacity(MAX_HISTORY_POINTS);
        let prefill_points = 360;
        for tick in 0..prefill_points {
            let timestamp = -((prefill_points - tick) as f64 * sample_interval as f64);
            history.push_back(generate_sample(tick, timestamp, phase));
        }

        Self {
            definition,
            status: ConnectionStatus::Connected,
            history,
            phase,
            tick: prefill_points,
            last_update: Instant::now(),
        }
    }

    pub fn update_if_due(&mut self, sample_interval: u64, timestamp: f64) {
        if self.status != ConnectionStatus::Connected
            || self.last_update.elapsed().as_secs_f64() < sample_interval as f64
        {
            return;
        }

        self.history
            .push_back(generate_sample(self.tick, timestamp, self.phase));
        self.tick += 1;
        self.last_update = Instant::now();
        if self.history.len() > MAX_HISTORY_POINTS {
            self.history.pop_front();
        }
    }

    pub fn latest(&self) -> Option<&MetricSample> {
        self.history.back()
    }
}

fn generate_sample(tick: u64, timestamp: f64, phase: f64) -> MetricSample {
    let t = tick as f64;
    let wave = |period: f64, offset: f64| ((t / period) + phase + offset).sin();
    let positive_wave = |period: f64, offset: f64| (wave(period, offset) + 1.0) * 0.5;

    let cpu = (42.0 + wave(11.0, 0.0) * 22.0 + wave(3.7, 1.0) * 7.0).clamp(2.0, 98.0);
    let cpu_cores = (0..8)
        .map(|core| (cpu + wave(2.5 + core as f64 * 0.4, core as f64) * 18.0).clamp(0.0, 100.0))
        .collect();

    let memory_used = (48.0 + wave(89.0, 0.3) * 7.0).clamp(20.0, 75.0);
    let memory_cache = (18.0 + wave(43.0, 2.1) * 4.0).clamp(8.0, 25.0);

    MetricSample {
        timestamp,
        cpu,
        cpu_cores,
        memory_used,
        memory_cache,
        network_rx: 3.0 + positive_wave(5.2, 0.2).powi(4) * (62.0 + phase * 5.0),
        network_tx: 1.0 + positive_wave(7.4, 1.7).powi(5) * (34.0 + phase * 3.0),
        disk_read: 0.5 + positive_wave(6.1, 0.8).powi(6) * (85.0 + phase * 2.0),
        disk_write: 0.3 + positive_wave(8.7, 2.7).powi(7) * (48.0 + phase * 2.0),
        disk_iops: 20.0 + positive_wave(4.3, 0.1) * 550.0,
        disk_utilisation: (12.0 + positive_wave(6.7, 1.2) * 72.0).clamp(0.0, 100.0),
    }
}
