// rtop, Apache-2.0; original, not ported.

//! The gpu collectors of Linux against btop's own: every row of tests/golden/gpu_linux.tsv holds a made-up machine, step
//! by step, and what btop v1.4.8 made of it (tools/golden/gpu_linux_probe.cpp). The libraries answer from the row's
//! lines here; the sysfs cards are files below a folder of the test's own.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use super::*;
use intel::Place;

const GOLDEN: &str = include_str!("../../../tests/golden/gpu_linux.tsv");

/// What the libraries and the kernel have: a key that is not there is a function that fails
#[derive(Clone, Default)]
struct Stub {
    lines: Arc<Mutex<HashMap<String, String>>>,
    calls: Arc<Mutex<Vec<&'static str>>>,
}

impl Stub {
    fn get(&self, key: &str) -> Option<String> {
        self.lines.lock().unwrap().get(key).cloned()
    }

    fn numbers(&self, key: &str) -> Option<Vec<u64>> {
        let text = self.get(key)?;
        // as strtoull reads it: "-5" wraps
        let number = |n: &str| match n.strip_prefix('-') {
            Some(n) => n.parse::<u64>().unwrap().wrapping_neg(),
            None => n.parse().unwrap(),
        };
        Some(text.split(' ').map(number).collect())
    }

    fn note(&self, call: &'static str) {
        self.calls.lock().unwrap().push(call);
    }
}

struct Nvidia(Stub);

/// The handles are the cards' numbers + 1, and 0 for a card that gave none
fn card(device: usize) -> String {
    format!("nvml.{}", device as i64 - 1)
}

impl nvml::Calls for Nvidia {
    fn device_count(&self) -> Option<u32> {
        self.0.numbers("nvml.count").map(|n| n[0] as u32)
    }
    fn handle(&self, index: u32) -> Option<usize> {
        let key = format!("nvml.{index}.handle");
        self.0.get(&key).map(|_| index as usize + 1)
    }
    fn name(&self, device: usize) -> Option<String> {
        self.0.get(&format!("{}.name", card(device)))
    }
    fn number(&self, what: nvml::Number, device: usize) -> Option<u32> {
        use nvml::Number::*;
        let name = match what {
            PowerLimit => "limit",
            ShutdownTemperature => "maxtemp",
            GraphicsClock => "clock",
            MemoryClock => "memclock",
            Power => "power",
            PowerState => "state",
            Temperature => "temp",
            PcieTx => "tx",
            PcieRx => "rx",
            Encoder => "encoder",
            Decoder => "decoder",
        };
        let numbers = self.0.numbers(&format!("{}.{name}", card(device)));
        numbers.map(|n| n[0] as u32)
    }
    fn utilization(&self, device: usize) -> Option<(u32, u32)> {
        let numbers = self.0.numbers(&format!("{}.busy", card(device)))?;
        Some((numbers[0] as u32, numbers[1] as u32))
    }
    fn memory(&self, device: usize) -> Option<(u64, u64)> {
        let numbers = self.0.numbers(&format!("{}.memory", card(device)))?;
        Some((numbers[0], numbers[1]))
    }
    fn shutdown(self) -> bool {
        self.0.note("nvmlShutdown");
        true
    }
}

struct Rocm(Stub);

impl rsmi::Calls for Rocm {
    fn device_count(&self) -> Option<u32> {
        self.0.numbers("rsmi.count").map(|n| n[0] as u32)
    }
    fn name(&self, index: u32) -> Option<String> {
        self.0.get(&format!("rsmi.{index}.name"))
    }
    fn number(&self, what: rsmi::Number, index: u32) -> Option<u64> {
        use rsmi::Number::*;
        let (name, is_narrow) = match what {
            PowerCap => ("cap", false),
            Power => ("power", false),
            MaxTemperature => ("maxtemp", false),
            Temperature => ("temp", false),
            Busy => ("busy", true),
            MemoryBusy => ("membusy", true),
            MemoryTotal => ("total", false),
            MemoryUsed => ("used", false),
        };
        let value = self.0.numbers(&format!("rsmi.{index}.{name}"))?[0];
        Some(if is_narrow {
            (value as u32).into()
        } else {
            value
        })
    }
    fn frequency(&self, clock: rsmi::Clock, index: u32) -> Option<u64> {
        let name = match clock {
            rsmi::Clock::Gpu => "clock",
            rsmi::Clock::Memory => "memclock",
        };
        let numbers = self.0.numbers(&format!("rsmi.{index}.{name}"))?;
        let mut list = [0; 33];
        list[..numbers.len() - 2].copy_from_slice(&numbers[2..]);
        rsmi::current(numbers[0] as u32, numbers[1] as u32, &list)
    }
    fn pcie(&self, index: u32) -> Option<(u64, u64)> {
        let numbers = self.0.numbers(&format!("rsmi.{index}.pcie"))?;
        Some((numbers[0], numbers[1]))
    }
    fn shutdown(self) -> bool {
        self.0.note("rsmi_shut_down");
        true
    }
}

/// The counters of the i915, by the number that `open` gave
struct Counters {
    stub: Stub,
    /// Each one's key and its leader
    opened: Mutex<Vec<(String, Option<i32>)>>,
}

impl Counters {
    fn value(&self, key: &str) -> u64 {
        self.stub.numbers(key).map_or(0, |n| n[0])
    }
}

impl Perf for Counters {
    fn open(&self, kind: u64, config: u64, place: Place) -> Result<i32, i32> {
        if let Some(error) = self.stub.numbers("perf.error") {
            return Err(error[0] as i32);
        }
        let key = format!("perf.{kind}.{config:x}");
        self.stub.get(&key).ok_or(2)?;
        let mut opened = self.opened.lock().unwrap();
        let leader = match place {
            Place::After(leader) => Some(leader),
            _ => None,
        };
        opened.push((key, leader));
        Ok(opened.len() as i32 - 1)
    }
    fn read(&self, leader: i32, values: &mut [u64]) -> Option<u64> {
        let opened = self.opened.lock().unwrap();
        let mut group = vec![&opened[leader as usize].0];
        group.extend(opened.iter().filter(|o| o.1 == Some(leader)).map(|o| &o.0));
        assert_eq!(group.len(), values.len());
        for (value, key) in values.iter_mut().zip(group) {
            *value = self.value(key);
        }
        Some(self.value("perf.time"))
    }
    fn close(&self, _fd: i32) {}
}

fn joined<'a>(values: impl IntoIterator<Item = &'a i64>) -> String {
    let values: Vec<String> = values.into_iter().map(i64::to_string).collect();
    values.join(",")
}

fn show(data: &GpuData) -> String {
    let mut out = String::new();
    for (gpu, name) in data.gpus.iter().zip(&data.names) {
        let s = &gpu.supported;
        let supported = [
            s.gpu_utilization,
            s.mem_utilization,
            s.gpu_clock,
            s.mem_clock,
            s.pwr_usage,
            s.pwr_state,
            s.temp_info,
            s.mem_total,
            s.mem_used,
            s.pcie_txrx,
            s.encoder_utilization,
            s.decoder_utilization,
        ]
        .map(|on| if on { '1' } else { '0' });
        let numbers = [
            gpu.gpu_clock_speed.into(),
            gpu.pwr_usage,
            gpu.pwr_max_usage,
            gpu.pwr_state,
            gpu.temp_max,
            gpu.mem_total,
            gpu.mem_used,
            gpu.mem_clock_speed,
            gpu.pcie_tx,
            gpu.pcie_rx,
            gpu.encoder_utilization,
            gpu.decoder_utilization,
        ];
        out += &format!(
            "{name}|{}|{}|{}|{}|{}|{}|{};",
            supported.iter().collect::<String>(),
            joined(&numbers),
            joined(&gpu.totals),
            joined(&gpu.vram_totals),
            joined(&gpu.pwr_totals),
            joined(&gpu.temp),
            joined(&gpu.mem_utilization_percent),
        );
    }
    out + &format!(
        "{}|{}|{}|{}",
        data.pwr_total_max,
        joined(&data.average),
        joined(&data.vram_total),
        joined(&data.pwr_total)
    )
}

/// A step's lines, those that changed, go to the answers of the stubs and, below <root>, to the files of /sys. Returns the order in
/// which btop's system listed the cards
fn world(lines: &str, stub: &Stub, root: &Path) -> Vec<PathBuf> {
    let (mut answers, mut order) = (stub.lines.lock().unwrap(), Vec::new());
    for line in lines.split('\u{a6}').skip(1) {
        let Some((key, value)) = line.split_once(' ') else {
            answers.remove(line);
            continue;
        };
        if key == "order" {
            order.push(root.join("drm").join(value));
        } else if key.starts_with("drm/") || key.starts_with("sys/") {
            let path = root.join(key);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if !key.ends_with("/driver") {
                std::fs::write(&path, format!("{value}\n")).unwrap();
            } else if !path.is_symlink() {
                std::os::unix::fs::symlink(format!("../../bus/pci/drivers/{value}"), &path)
                    .unwrap();
            }
        } else {
            answers.insert(key.to_string(), value.to_string());
        }
    }
    order
}

/// btop lists them in the order of a hash map, which is another in Linux's C++ library than in macOS's
#[test]
fn the_fields_have_btops_order() {
    let btop = GOLDEN.lines().next().unwrap();
    let btop = btop.strip_prefix("fields\t").unwrap();
    assert_eq!(crate::collect::gpu::FIELDS_ON_LINUX.join(" "), btop);
}

#[test]
fn every_value_is_btops() {
    if !crate::shared::gpu_support() {
        return; // ARM Linux: neither btop nor rtop has the settings of the gpus there
    }
    let (mut rows, mut steps, mut wrong) = (0, 0, Vec::new());
    for line in GOLDEN.lines().skip(1) {
        let row: Vec<&str> = line.split('\t').collect();
        let [shown, libraries, script, expected, calls] = row[..] else {
            panic!("a row has five columns: {line}")
        };
        let root = std::env::temp_dir().join(format!("rtop-gpu-{}-{rows}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let (stub, mut cfg) = (Stub::default(), Config::new());
        cfg.set_s("shown_gpus", shown);
        let mut data = GpuData {
            linux: true,
            ..GpuData::default()
        };
        let mut sources: Sources<Nvidia, Rocm, Counters> = Sources::default();
        let both = script.split('\u{2016}').zip(expected.split('\u{2016}'));
        for (k, (step, expected)) in both.enumerate() {
            let order = world(step, &stub, &root);
            let settings = step.split('\u{a6}').next().unwrap();
            let (flags, width) = settings.split_once(' ').unwrap();
            let keys = [
                "check_temp",
                "nvml_measure_pcie_speeds",
                "rsmi_measure_pcie_speeds",
            ];
            for (key, flag) in keys.into_iter().zip(flags.chars()) {
                cfg.set_b(key, flag == '1');
            }
            if k == 0 {
                let load = |at: usize, call| {
                    (libraries.as_bytes()[at] == b'1').then(|| {
                        stub.note(call);
                        stub.clone()
                    })
                };
                let nvidia = || load(0, "nvmlInit").map(Nvidia);
                let rocm = || load(1, "rsmi_init").map(Rocm);
                let counters = Counters {
                    stub: stub.clone(),
                    opened: Mutex::default(),
                };
                let sys = root.join("sys");
                sources = Sources::init(&cfg, &mut data, nvidia, rocm, counters, &order, &sys);
            } else if !data.gpus.is_empty() {
                sources.collect(&mut data, &cfg);
                data.finish(width.parse().unwrap());
            }
            steps += 1;
            let got = show(&data);
            if got != expected {
                wrong.push(format!(
                    "row {rows} step {k} {settings}\n  btop {expected}\n  rtop {got}"
                ));
            }
        }
        sources.shutdown();
        let got = stub.calls.lock().unwrap().join(",");
        if got != calls {
            wrong.push(format!(
                "row {rows}: btop called {calls:?}, rtop called {got:?}"
            ));
        }
        let _ = std::fs::remove_dir_all(&root);
        rows += 1;
    }
    assert!(rows >= 240, "only {rows} golden rows");
    assert!(
        wrong.is_empty(),
        "{} of {steps} steps differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(4)].join("\n")
    );
}

/// tests/golden/intel_names.tsv: the first and the last id of a run, and what btop calls them
#[test]
fn intels_names_are_btops() {
    let mut btop = vec![String::new(); 1 << 16];
    for line in include_str!("../../../tests/golden/intel_names.tsv").lines() {
        let part: Vec<&str> = line.split('\t').collect();
        let id = |text| usize::from_str_radix(text, 16).unwrap();
        btop[id(part[0])..=id(part[1])].fill(part[2].to_string());
    }
    let wrong: Vec<String> = (0..=u16::MAX)
        .filter(|&id| intel_names::name(id) != btop[usize::from(id)])
        .map(|id| {
            let (rtop, btop) = (intel_names::name(id), &btop[usize::from(id)]);
            format!("{id:04x}: btop {btop:?}, rtop {rtop:?}")
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} ids:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn the_version_decides_between_two_lists() {
    for (major, has_v6_symbol, list) in [
        (1, false, Some(5)),
        (1, true, Some(6)),
        (5, false, Some(5)),
        (5, true, Some(5)),
        (6, true, Some(6)),
        (7, false, Some(6)),
        (4, true, None),
        (8, true, None),
    ] {
        assert_eq!(rsmi::list_version(major, has_v6_symbol), list, "{major}");
    }
}
