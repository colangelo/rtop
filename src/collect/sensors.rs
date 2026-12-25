// Port of osx/sensors.cpp (btop v1.4.8): the temperatures of Apple silicon, from the HID event system
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

use std::collections::BTreeMap;
use std::ffi::{c_int, c_void};
use std::time::Duration;

use super::cf::{CFTypeRef, Owned, to_string};

const EVENT_TYPE_TEMPERATURE: i64 = 15;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreate(allocator: CFTypeRef) -> CFTypeRef;
    fn IOHIDEventSystemClientSetMatching(client: CFTypeRef, matching: CFTypeRef) -> c_int;
    fn IOHIDEventSystemClientCopyServices(client: CFTypeRef) -> CFTypeRef;
    fn IOHIDServiceClientCopyProperty(service: *const c_void, property: CFTypeRef) -> CFTypeRef;
    fn IOHIDServiceClientCopyEvent(
        service: *const c_void,
        kind: i64,
        options: i32,
        timestamp: i64,
    ) -> CFTypeRef;
    fn IOHIDEventGetFloatValue(event: CFTypeRef, field: i32) -> f64;
}

unsafe extern "C" {
    fn clock_gettime_nsec_np(clock: c_int) -> u64;
}

/// Time since boot, sleep included. `Instant` stops while the Mac sleeps
fn time_awake_and_asleep() -> Duration {
    const CLOCK_MONOTONIC_RAW: c_int = 4;
    // SAFETY: takes a clock number, touches no memory.
    Duration::from_nanos(unsafe { clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) })
}

/// Celsius; 0 and empty when no sensor counts
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Temps {
    pub package: i64,
    /// One value per sensor, not per core
    pub cores: Vec<i64>,
}

/// The number after <prefix> in <name>
fn parse_sensor_index(name: &str, prefix: &str) -> Option<u64> {
    let rest = name.strip_prefix(prefix)?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    rest[..digits].parse().ok()
}

/// btop sums from an integer 0, so every addition drops the decimals
fn avg_to_long(temps: &[f64]) -> i64 {
    if temps.is_empty() {
        return 0;
    }
    temps.iter().fold(0i64, |sum, t| (sum as f64 + t) as i64) / temps.len() as i64
}

fn is_die(name: &str) -> bool {
    ["eACC", "pACC", "PMU tdie"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn is_soc(name: &str) -> bool {
    name.starts_with("SOC MTR Temp Sensor")
}

/// Older chips name them "GPU MTR Temp Sensor", newer ones "PMU TP" and a "g" at the end
fn is_gpu(name: &str) -> bool {
    name.contains("GPU") || (name.starts_with("PMU TP") && name.ends_with('g'))
}

fn is_valid(temp: f64) -> bool {
    temp > 0.0 && temp < 150.0
}

/// Pick the sensors that stand for the cpu
fn from_readings(readings: &[(&str, f64)]) -> Temps {
    let (mut acc, mut tdie, mut soc) = (Vec::new(), Vec::new(), Vec::new());
    let mut acc_named: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    let mut tdie_indexed: BTreeMap<u64, Vec<f64>> = BTreeMap::new();
    for &(name, temp) in readings {
        if !is_valid(temp) {
            continue;
        }
        if name.starts_with("eACC") || name.starts_with("pACC") {
            acc.push(temp);
            acc_named.entry(name).or_default().push(temp);
        } else if name.starts_with("PMU tdie") {
            tdie.push(temp);
            if let Some(index) = parse_sensor_index(name, "PMU tdie") {
                tdie_indexed.entry(index).or_default().push(temp);
            }
        } else if is_soc(name) {
            soc.push(temp);
        }
    }
    let averages = |lists: Vec<&Vec<f64>>| {
        lists
            .into_iter()
            .map(|t| avg_to_long(t))
            .filter(|&t| t > 0)
            .collect()
    };
    let cores = if tdie_indexed.is_empty() {
        averages(acc_named.values().collect())
    } else {
        averages(tdie_indexed.values().collect())
    };
    let package = [acc, tdie, soc]
        .iter()
        .find(|t| !t.is_empty())
        .map_or(0, |t| avg_to_long(t));
    Temps { package, cores }
}

/// Which sensors answered a reading, and how many
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Answers {
    #[default]
    None,
    Die(usize),
    Soc(usize),
    Gpu(usize),
}

impl Answers {
    /// At least as many of the same kind as at <first>
    fn no_fewer_than(self, first: Self) -> bool {
        match (self, first) {
            (Self::Die(now), Self::Die(first))
            | (Self::Soc(now), Self::Soc(first))
            | (Self::Gpu(now), Self::Gpu(first)) => now >= first,
            _ => false,
        }
    }
}

/// A connection to the HID event system, with the sensors `from_readings` can use
struct Hid {
    /// Name and service; the services live as long as `_services`
    sensors: Vec<(String, CFTypeRef)>,
    /// `time_awake_and_asleep` at the connection
    made: Duration,
    /// The sensors that had a value at the first reading, which `read` makes
    valid: Answers,
    // dropped in this order
    _services: Owned,
    _system: Owned,
}

impl Hid {
    /// Connect, and keep the sensors whose name is <wanted>
    fn connect(wanted: fn(&str) -> bool) -> Option<Self> {
        // PrimaryUsagePage 0xff00 and PrimaryUsage 5 are the temperature sensors; `ioreg -lfx` shows them
        let matching = Owned::numbers([("PrimaryUsagePage", 0xff00), ("PrimaryUsage", 5)])?;
        let product = Owned::string("Product")?;
        let mut sensors = Vec::new();
        // SAFETY: Create and Copy results are owned and checked for null. CopyServices returns an array of services,
        // which live as long as it does, and "Product" is a string.
        unsafe {
            let system = Owned::new(IOHIDEventSystemClientCreate(std::ptr::null()))?;
            IOHIDEventSystemClientSetMatching(system.as_ref(), matching.as_ref());
            let services = Owned::new(IOHIDEventSystemClientCopyServices(system.as_ref()))?;
            for service in services.elements().filter(|s| !s.is_null()) {
                let name = Owned::new(IOHIDServiceClientCopyProperty(service, product.as_ref()));
                if let Some(name) = name.and_then(|n| to_string(n.as_ref()))
                    && wanted(&name)
                {
                    sensors.push((name, service));
                }
            }
            Some(Self {
                sensors,
                made: time_awake_and_asleep(),
                valid: Answers::None,
                _services: services,
                _system: system,
            })
        }
    }

    fn read(&self, wanted: fn(&str) -> bool) -> Vec<(&str, f64)> {
        let temp = |service: CFTypeRef| {
            // SAFETY: the service is alive (see `sensors`), and the field is the temperature event's only value.
            unsafe {
                let event = Owned::new(IOHIDServiceClientCopyEvent(
                    service,
                    EVENT_TYPE_TEMPERATURE,
                    0,
                    0,
                ));
                event.map_or(0.0, |e| {
                    IOHIDEventGetFloatValue(e.as_ref(), (EVENT_TYPE_TEMPERATURE as i32) << 16)
                })
            }
        };
        self.sensors
            .iter()
            .filter(|(name, _)| wanted(name))
            .map(|(name, service)| (name.as_str(), temp(*service)))
            .collect()
    }

    /// The temperatures, and the sensors they come from
    fn read_temps(&self) -> (Temps, Answers) {
        let count = |readings: &[(&str, f64)]| readings.iter().filter(|r| is_valid(r.1)).count();
        let readings = self.read(is_die);
        let die = count(&readings);
        if die > 0 {
            return (from_readings(&readings), Answers::Die(die));
        }
        // the SOC sensors only count when no other has a value
        let readings = self.read(is_soc);
        let answers = match count(&readings) {
            0 => Answers::None,
            soc => Answers::Soc(soc),
        };
        (from_readings(&readings), answers)
    }
}

/// btop's `ThermalSensors`. btop connects anew and reads every sensor each time, which was nearly all the cpu box cost.
/// This keeps the connection and reads only the sensors that count, with the same result.
#[derive(Default)]
pub struct SensorReader(Option<Hid>);

// SAFETY: CoreFoundation reference counts are atomic, and `&mut self` lets one thread at a time use the connection.
unsafe impl Send for SensorReader {}

impl SensorReader {
    /// Services come and go (sleep, new hardware), so do not trust a connection for longer than this
    const MAX_AGE: Duration = Duration::from_secs(60);

    /// btop's `ThermalSensors::getSensors`
    pub fn read(&mut self) -> Temps {
        if let Some(hid) = &self.0 {
            let (temps, valid) = hid.read_temps();
            if Self::is_current(time_awake_and_asleep() - hid.made, valid, hid.valid) {
                return temps;
            }
        }
        self.0 = Hid::connect(|name| is_die(name) || is_soc(name));
        let Some(hid) = &mut self.0 else {
            return Temps::default();
        };
        let (temps, valid) = hid.read_temps();
        hid.valid = valid;
        temps
    }

    /// A service that stops answering, as after a sleep, leaves fewer values, and then every later core would show
    /// another core's sensor
    fn is_current(age: Duration, answers: Answers, first: Answers) -> bool {
        age < Self::MAX_AGE && answers.no_fewer_than(first)
    }
}

/// The average of the sensors with a value
fn gpu_average(readings: &[(&str, f64)]) -> (Option<i64>, Answers) {
    let valid: Vec<f64> = readings
        .iter()
        .map(|r| r.1)
        .filter(|&t| is_valid(t))
        .collect();
    let average = valid.iter().sum::<f64>() / valid.len() as f64;
    (
        (!valid.is_empty()).then(|| average.round() as i64),
        Answers::Gpu(valid.len()),
    )
}

/// btop's `get_gpu_temp_iohid`, with a kept connection. Many Macs have no such sensor: then this costs nothing
#[derive(Default)]
pub struct GpuSensors(Option<Hid>);

impl GpuSensors {
    pub fn read(&mut self) -> Option<i64> {
        if let Some(hid) = &self.0 {
            let (temp, valid) = gpu_average(&hid.read(is_gpu));
            if SensorReader::is_current(time_awake_and_asleep() - hid.made, valid, hid.valid) {
                return temp;
            }
        }
        self.0 = Hid::connect(is_gpu);
        let hid = self.0.as_mut()?;
        let (temp, valid) = gpu_average(&hid.read(is_gpu));
        hid.valid = valid;
        temp
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// "name=temp;" pairs of a golden row, read as `Hid::read_temps` does: SOC sensors only as a last resort
    pub fn golden(text: &str) -> Temps {
        let pairs = text.split_terminator(';').filter_map(|p| p.split_once('='));
        let readings: Vec<(&str, f64)> = pairs
            .map(|(name, temp)| (name, temp.parse().unwrap()))
            .collect();
        let only = |wanted: fn(&str) -> bool| -> Vec<_> {
            readings.iter().copied().filter(|r| wanted(r.0)).collect()
        };
        let die = only(is_die);
        let some = die.iter().any(|&(_, temp)| is_valid(temp));
        let temps = from_readings(&if some { die } else { only(is_soc) });
        assert_eq!(
            temps,
            from_readings(&readings),
            "leaving sensors out changed the result"
        );
        temps
    }

    /// The gpu's temperature from "name=temp;" pairs, read as `GpuSensors::read` does
    pub fn golden_gpu(text: &str) -> Option<i64> {
        let pairs = text.split_terminator(';').filter_map(|p| p.split_once('='));
        let readings = pairs.map(|(name, temp)| (name, temp.parse().unwrap()));
        gpu_average(&readings.filter(|r| is_gpu(r.0)).collect::<Vec<_>>()).0
    }

    #[test]
    fn a_connection_is_renewed_when_old_or_when_sensors_stop_answering() {
        use Answers::{Die, None, Soc};
        let young = Duration::from_secs(59);
        let current = SensorReader::is_current;
        assert!(current(young, Die(42), Die(42)) && current(young, Die(43), Die(42)));
        assert!(!current(young, Die(41), Die(42)));
        assert!(!current(Duration::from_secs(60), Die(42), Die(42)));
        // a Mac with SOC sensors only keeps its connection too
        assert!(current(young, Soc(2), Soc(2)) && !current(young, Soc(1), Soc(2)));
        assert!(!current(young, Soc(2), Die(42)) && !current(young, None, None));
    }

    /// Waits up to RTOP_SLEEP_HOURS for the Mac to sleep by itself, then compares for two more minutes
    #[test]
    #[ignore = "needs a real Mac that sleeps: set RTOP_SLEEP_HOURS"]
    fn sleep_kept_connection_follows_a_new_one() {
        let Some(hours) = std::env::var("RTOP_SLEEP_HOURS")
            .ok()
            .and_then(|h| h.parse::<u64>().ok())
        else {
            return println!("RTOP_SLEEP_HOURS is not set: nothing tested");
        };
        let slept = {
            let (all, awake) = (time_awake_and_asleep(), std::time::Instant::now());
            move || (time_awake_and_asleep() - all).saturating_sub(awake.elapsed())
        };
        let start = time_awake_and_asleep();
        let mut kept = SensorReader::default();
        let (mut last, mut after, mut renewed) = (Duration::ZERO, 0, 0);
        while after < 60 {
            assert!(
                time_awake_and_asleep() - start < Duration::from_secs(hours * 3600),
                "the Mac did not sleep"
            );
            let made = kept.0.as_ref().map(|hid| hid.made);
            let (a, b) = (kept.read(), SensorReader::default().read());
            assert_eq!(
                a.cores.len(),
                b.cores.len(),
                "after {:?} asleep: {a:?} {b:?}",
                slept()
            );
            if slept() > last + Duration::from_secs(5) {
                renewed = i32::from(kept.0.as_ref().map(|hid| hid.made) != made);
                println!(
                    "slept {:?}; renewed at the first read: {renewed}; kept {a:?} new {b:?}",
                    slept() - last
                );
                last = slept();
            }
            after += i32::from(last > Duration::ZERO);
            std::thread::sleep(Duration::from_secs(if after > 0 { 2 } else { 10 }));
        }
        println!("compared {after} times after waking, renewed at the first read: {renewed}");
    }

    #[test]
    #[ignore = "needs a real Mac: run with --ignored"]
    fn live_kept_connection_follows_a_new_one() {
        let mut kept = SensorReader::default();
        for _ in 0..5 {
            let (a, b) = (kept.read(), SensorReader::default().read());
            assert!(
                a.package > 0 && a.cores.len() == b.cores.len(),
                "{a:?} {b:?}"
            );
            assert!(
                a.cores
                    .iter()
                    .zip(&b.cores)
                    .all(|(x, y)| (x - y).abs() <= 6),
                "{a:?} {b:?}"
            );
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}
