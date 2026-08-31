use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryCounters {
    pub total_kib: u64,
    pub free_kib: u64,
    pub cache_kib: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkCounters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskCounters {
    pub reads: u64,
    pub sectors_read: u64,
    pub writes: u64,
    pub sectors_written: u64,
    pub io_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcSnapshot {
    pub cpu: CpuTimes,
    pub cpu_cores: Vec<CpuTimes>,
    pub memory: MemoryCounters,
    pub networks: BTreeMap<String, NetworkCounters>,
    pub disks: BTreeMap<String, DiskCounters>,
    pub zfs_arc_size_bytes: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct MetricValues {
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
    pub network_interface: String,
    pub disk_device: String,
    pub interfaces: Vec<String>,
    pub devices: Vec<String>,
}

pub fn parse_procfs(
    stat: &str,
    meminfo: &str,
    net_dev: &str,
    diskstats: &str,
) -> Result<ProcSnapshot, String> {
    let (cpu, cpu_cores) = parse_stat(stat)?;
    Ok(ProcSnapshot {
        cpu,
        cpu_cores,
        memory: parse_meminfo(meminfo)?,
        networks: parse_net_dev(net_dev)?,
        disks: parse_diskstats(diskstats)?,
        zfs_arc_size_bytes: None,
    })
}

pub fn parse_zfs_arc_size(input: &str) -> Option<u64> {
    input.lines().find_map(|line| {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        (fields.first().copied() == Some("size"))
            .then(|| fields.last()?.parse::<u64>().ok())
            .flatten()
    })
}

pub fn parse_stat(input: &str) -> Result<(CpuTimes, Vec<CpuTimes>), String> {
    let mut aggregate = None;
    let mut cores = Vec::new();
    for line in input.lines() {
        let mut fields = line.split_whitespace();
        let Some(name) = fields.next() else { continue };
        if name != "cpu" && !is_cpu_core(name) {
            continue;
        }
        let values = fields
            .map(|field| {
                field
                    .parse::<u64>()
                    .map_err(|_| format!("invalid integer in /proc/stat CPU line: {field}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if values.len() < 4 {
            return Err(format!("too few counters in /proc/stat line for {name}"));
        }
        let idle = values[3].saturating_add(values.get(4).copied().unwrap_or(0));
        let times = CpuTimes {
            total: values.iter().copied().sum(),
            idle,
        };
        if name == "cpu" {
            aggregate = Some(times);
        } else {
            cores.push(times);
        }
    }
    aggregate
        .map(|cpu| (cpu, cores))
        .ok_or_else(|| "aggregate CPU line is missing from /proc/stat".to_owned())
}

fn is_cpu_core(name: &str) -> bool {
    name.strip_prefix("cpu").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
    })
}

pub fn parse_meminfo(input: &str) -> Result<MemoryCounters, String> {
    let mut values = BTreeMap::new();
    for line in input.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(value) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(value) = value.parse::<u64>() {
            values.insert(name, value);
        }
    }
    let required = |name: &str| {
        values
            .get(name)
            .copied()
            .ok_or_else(|| format!("{name} is missing from /proc/meminfo"))
    };
    let total_kib = required("MemTotal")?;
    let free_kib = required("MemFree")?;
    let buffers = values.get("Buffers").copied().unwrap_or(0);
    let cached = values.get("Cached").copied().unwrap_or(0);
    let reclaimable = values.get("SReclaimable").copied().unwrap_or(0);
    let shmem = values.get("Shmem").copied().unwrap_or(0);
    let cache_kib = buffers
        .saturating_add(cached)
        .saturating_add(reclaimable)
        .saturating_sub(shmem)
        .min(total_kib.saturating_sub(free_kib));
    Ok(MemoryCounters {
        total_kib,
        free_kib,
        cache_kib,
    })
}

pub fn parse_net_dev(input: &str) -> Result<BTreeMap<String, NetworkCounters>, String> {
    let mut networks = BTreeMap::new();
    for line in input.lines() {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let fields = counters.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 16 {
            return Err(format!(
                "too few counters for network interface {}",
                name.trim()
            ));
        }
        let parse = |index: usize| {
            fields[index]
                .parse::<u64>()
                .map_err(|_| format!("invalid counter for network interface {}", name.trim()))
        };
        networks.insert(
            name.trim().to_owned(),
            NetworkCounters {
                rx_bytes: parse(0)?,
                tx_bytes: parse(8)?,
            },
        );
    }
    if networks.is_empty() {
        Err("no interfaces found in /proc/net/dev".to_owned())
    } else {
        Ok(networks)
    }
}

pub fn parse_diskstats(input: &str) -> Result<BTreeMap<String, DiskCounters>, String> {
    let mut disks = BTreeMap::new();
    for line in input.lines() {
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 14 {
            continue;
        }
        let name = fields[2];
        let parse = |index: usize| {
            fields[index]
                .parse::<u64>()
                .map_err(|_| format!("invalid counter for disk device {name}"))
        };
        disks.insert(
            name.to_owned(),
            DiskCounters {
                reads: parse(3)?,
                sectors_read: parse(5)?,
                writes: parse(7)?,
                sectors_written: parse(9)?,
                io_ms: parse(12)?,
            },
        );
    }
    if disks.is_empty() {
        Err("no devices found in /proc/diskstats".to_owned())
    } else {
        Ok(disks)
    }
}

pub fn compute_metrics(
    previous: &ProcSnapshot,
    current: &ProcSnapshot,
    elapsed_seconds: f64,
    interface_override: Option<&str>,
    device_override: Option<&str>,
    include_zfs_arc: bool,
) -> MetricValues {
    let elapsed_seconds = elapsed_seconds.max(0.001);
    let interfaces = current.networks.keys().cloned().collect::<Vec<_>>();
    let devices = current
        .disks
        .keys()
        .filter(|name| is_selectable_device(name))
        .cloned()
        .collect::<Vec<_>>();
    let network_interface = select_interface(previous, current, interface_override);
    let disk_device = select_device(previous, current, device_override);

    let (network_rx, network_tx) = network_interface
        .as_ref()
        .and_then(|name| Some((previous.networks.get(name)?, current.networks.get(name)?)))
        .map(|(old, new)| {
            (
                rate_mib(delta(new.rx_bytes, old.rx_bytes), elapsed_seconds),
                rate_mib(delta(new.tx_bytes, old.tx_bytes), elapsed_seconds),
            )
        })
        .unwrap_or_default();

    let (disk_read, disk_write, disk_iops, disk_utilisation) = disk_device
        .as_ref()
        .and_then(|name| Some((previous.disks.get(name)?, current.disks.get(name)?)))
        .map(|(old, new)| {
            let read_bytes = delta(new.sectors_read, old.sectors_read).saturating_mul(512);
            let write_bytes = delta(new.sectors_written, old.sectors_written).saturating_mul(512);
            let operations =
                delta(new.reads, old.reads).saturating_add(delta(new.writes, old.writes));
            let utilisation = delta(new.io_ms, old.io_ms) as f64 / (elapsed_seconds * 10.0);
            (
                rate_mib(read_bytes, elapsed_seconds),
                rate_mib(write_bytes, elapsed_seconds),
                operations as f64 / elapsed_seconds,
                utilisation.clamp(0.0, 100.0),
            )
        })
        .unwrap_or_default();

    let total = current.memory.total_kib.max(1) as f64;
    let zfs_arc_kib = current.zfs_arc_size_bytes.unwrap_or(0) / 1024;
    let included_zfs_arc_kib = if include_zfs_arc { zfs_arc_kib } else { 0 };
    let cache = current
        .memory
        .cache_kib
        .saturating_add(included_zfs_arc_kib)
        .min(
            current
                .memory
                .total_kib
                .saturating_sub(current.memory.free_kib),
        );
    let used = current
        .memory
        .total_kib
        .saturating_sub(current.memory.free_kib)
        .saturating_sub(cache);

    MetricValues {
        cpu: cpu_percent(&previous.cpu, &current.cpu),
        cpu_cores: previous
            .cpu_cores
            .iter()
            .zip(&current.cpu_cores)
            .map(|(old, new)| cpu_percent(old, new))
            .collect(),
        memory_used: used as f64 * 100.0 / total,
        memory_cache: cache as f64 * 100.0 / total,
        memory_zfs_arc: current
            .zfs_arc_size_bytes
            .map(|bytes| bytes as f64 / 1024.0 * 100.0 / total),
        memory_zfs_arc_bytes: current.zfs_arc_size_bytes,
        network_rx,
        network_tx,
        disk_read,
        disk_write,
        disk_iops,
        disk_utilisation,
        network_interface: network_interface.unwrap_or_else(|| "-".to_owned()),
        disk_device: disk_device.unwrap_or_else(|| "-".to_owned()),
        interfaces,
        devices,
    }
}

pub fn available_interfaces(snapshot: &ProcSnapshot) -> Vec<String> {
    snapshot.networks.keys().cloned().collect()
}

pub fn available_devices(snapshot: &ProcSnapshot) -> Vec<String> {
    snapshot
        .disks
        .keys()
        .filter(|name| is_selectable_device(name))
        .cloned()
        .collect()
}

fn cpu_percent(previous: &CpuTimes, current: &CpuTimes) -> f64 {
    let total = delta(current.total, previous.total);
    if total == 0 {
        return 0.0;
    }
    let idle = delta(current.idle, previous.idle).min(total);
    (total - idle) as f64 * 100.0 / total as f64
}

fn select_interface(
    _previous: &ProcSnapshot,
    current: &ProcSnapshot,
    requested: Option<&str>,
) -> Option<String> {
    if let Some(name) = requested.filter(|name| current.networks.contains_key(*name)) {
        return Some(name.to_owned());
    }
    current
        .networks
        .iter()
        .filter(|(name, _)| name.as_str() != "lo")
        .max_by_key(|(_, value)| value.rx_bytes.saturating_add(value.tx_bytes))
        .or_else(|| current.networks.iter().next())
        .map(|(name, _)| name.clone())
}

fn select_device(
    _previous: &ProcSnapshot,
    current: &ProcSnapshot,
    requested: Option<&str>,
) -> Option<String> {
    if let Some(name) = requested.filter(|name| current.disks.contains_key(*name)) {
        return Some(name.to_owned());
    }
    current
        .disks
        .iter()
        .filter(|(name, _)| is_whole_device(name))
        .max_by_key(|(_, value)| value.sectors_read.saturating_add(value.sectors_written))
        .map(|(name, _)| name.clone())
}

fn is_selectable_device(name: &str) -> bool {
    if ["loop", "ram", "zram", "fd", "sr"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return false;
    }
    true
}

fn is_whole_device(name: &str) -> bool {
    if !is_selectable_device(name) {
        return false;
    }
    if (name.starts_with("nvme") || name.starts_with("mmcblk"))
        && name.rsplit_once('p').is_some_and(|(_, suffix)| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return false;
    }
    if ["sd", "vd", "xvd", "hd"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
        && name.as_bytes().last().is_some_and(u8::is_ascii_digit)
    {
        return false;
    }
    true
}

fn delta(current: u64, previous: u64) -> u64 {
    current.saturating_sub(previous)
}

fn rate_mib(bytes: u64, elapsed_seconds: f64) -> f64 {
    bytes as f64 / elapsed_seconds / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT_1: &str = "cpu  100 0 50 750 20 10 20 0 0 0\ncpu0 50 0 25 375 10 5 10 0 0 0\ncpu1 50 0 25 375 10 5 10 0 0 0\nintr 1\n";
    const STAT_2: &str = "cpu  140 0 70 810 20 10 30 0 0 0\ncpu0 70 0 35 405 10 5 15 0 0 0\ncpu1 70 0 35 405 10 5 15 0 0 0\n";
    const MEM: &str = "MemTotal: 1000000 kB\nMemFree: 100000 kB\nBuffers: 50000 kB\nCached: 200000 kB\nSReclaimable: 30000 kB\nShmem: 10000 kB\n";
    const NET_1: &str = "Inter-| Receive | Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n eth0: 1048576 1 0 0 0 0 0 0 2097152 1 0 0 0 0 0 0\n";
    const NET_2: &str = "eth0: 3145728 2 0 0 0 0 0 0 6291456 2 0 0 0 0 0 0\nlo: 200 2 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n";
    const DISK_1: &str = "8 0 sda 10 0 100 10 20 0 200 20 0 30 40 0 0 0 0 0\n8 1 sda1 5 0 50 5 10 0 100 10 0 15 20 0 0 0 0 0\n";
    const DISK_2: &str = "8 0 sda 14 0 4196 10 26 0 8392 20 0 1030 40 0 0 0 0 0\n8 1 sda1 7 0 60 5 11 0 110 10 0 20 20 0 0 0 0 0\n";

    #[test]
    fn parses_all_required_proc_files() {
        let snapshot = parse_procfs(STAT_1, MEM, NET_1, DISK_1).unwrap();
        assert_eq!(snapshot.cpu_cores.len(), 2);
        assert_eq!(snapshot.memory.cache_kib, 270_000);
        assert_eq!(snapshot.networks["eth0"].tx_bytes, 2_097_152);
        assert_eq!(snapshot.disks["sda"].sectors_written, 200);
    }

    #[test]
    fn computes_counter_deltas_and_auto_selection() {
        let first = parse_procfs(STAT_1, MEM, NET_1, DISK_1).unwrap();
        let second = parse_procfs(STAT_2, MEM, NET_2, DISK_2).unwrap();
        let values = compute_metrics(&first, &second, 2.0, None, None, true);
        assert!((values.cpu - (70.0 * 100.0 / 130.0)).abs() < 0.001);
        assert_eq!(values.network_interface, "eth0");
        assert!((values.network_rx - 1.0).abs() < 0.001);
        assert!((values.network_tx - 2.0).abs() < 0.001);
        assert_eq!(values.disk_device, "sda");
        assert!((values.disk_read - 1.0).abs() < 0.001);
        assert!((values.disk_write - 2.0).abs() < 0.001);
        assert!((values.disk_iops - 5.0).abs() < 0.001);
        assert!((values.disk_utilisation - 50.0).abs() < 0.001);
        assert!((values.memory_used - 63.0).abs() < 0.001);
        assert!((values.memory_cache - 27.0).abs() < 0.001);
    }

    #[test]
    fn honors_valid_overrides_and_ignores_partitions_for_auto_disk() {
        let first = parse_procfs(STAT_1, MEM, NET_1, DISK_1).unwrap();
        let second = parse_procfs(STAT_2, MEM, NET_2, DISK_2).unwrap();
        let values = compute_metrics(&first, &second, 1.0, Some("lo"), Some("sda1"), true);
        assert_eq!(values.network_interface, "lo");
        assert_eq!(values.disk_device, "sda1");
        assert_eq!(values.devices, vec!["sda", "sda1"]);
    }

    #[test]
    fn reset_counters_do_not_underflow() {
        assert_eq!(delta(1, u64::MAX), 0);
    }

    #[test]
    fn parses_and_optionally_classifies_zfs_arc_as_cache() {
        let first = parse_procfs(STAT_1, MEM, NET_1, DISK_1).unwrap();
        let mut second = parse_procfs(STAT_2, MEM, NET_2, DISK_2).unwrap();
        second.zfs_arc_size_bytes =
            parse_zfs_arc_size("9 1 0x01 147 39984 0 0\nname type data\nsize 4 104857600\n");

        let included = compute_metrics(&first, &second, 2.0, None, None, true);
        assert_eq!(included.memory_zfs_arc_bytes, Some(104_857_600));
        assert!((included.memory_zfs_arc.unwrap() - 10.24).abs() < 0.001);
        assert!((included.memory_cache - 37.24).abs() < 0.001);
        assert!((included.memory_used - 52.76).abs() < 0.001);

        let excluded = compute_metrics(&first, &second, 2.0, None, None, false);
        assert!((excluded.memory_cache - 27.0).abs() < 0.001);
        assert!((excluded.memory_used - 63.0).abs() < 0.001);
        assert!(parse_zfs_arc_size("").is_none());
    }
}
