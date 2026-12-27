//! The gpus of Intel Macs, which btop does not show (rtop; original, not ported): the figures that the drivers of AMD and
//! Intel keep in the I/O registry, the ones Activity Monitor draws. They need no rights.

use std::ffi::{CStr, c_char, c_int, c_void};

use super::cf::{self, CFTypeRef, Owned};
use super::gpu::{GpuData, GpuInfo};
use crate::config::Config;
use crate::shared::GpuInfoSupported;

const SERVICE_PLANE: &CStr = c"IOService";
const STATISTICS: &str = "PerformanceStatistics";

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> *const c_void;
    fn IOServiceGetMatchingServices(
        port: u32,
        matching: *const c_void,
        iterator: *mut u32,
    ) -> c_int;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IOObjectRelease(object: u32) -> c_int;
    fn IORegistryEntryGetParentEntry(entry: u32, plane: *const c_char, parent: *mut u32) -> c_int;
    fn IORegistryEntryCreateCFProperty(
        entry: u32,
        key: CFTypeRef,
        allocator: CFTypeRef,
        options: u32,
    ) -> CFTypeRef;
}

/// An entry of the I/O registry, given back on drop
struct Entry(u32);

impl Entry {
    fn property(&self, key: &Owned) -> Option<Owned> {
        // SAFETY: the entry is alive; Create hands the property over.
        unsafe {
            Owned::new(IORegistryEntryCreateCFProperty(
                self.0,
                key.as_ref(),
                std::ptr::null(),
                0,
            ))
        }
    }

    fn parent(&self) -> Option<Self> {
        let mut parent = 0;
        // SAFETY: the entry is alive; the parent's reference is handed over when the answer is 0.
        let error =
            unsafe { IORegistryEntryGetParentEntry(self.0, SERVICE_PLANE.as_ptr(), &mut parent) };
        (error == 0 && parent != 0).then_some(Self(parent))
    }

    /// The drivers of all gpus
    fn accelerators() -> Vec<Self> {
        let mut found = Vec::new();
        // SAFETY: IOServiceGetMatchingServices consumes the dictionary; every entry is owned, the iterator released.
        unsafe {
            let mut iterator = 0;
            let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
            if IOServiceGetMatchingServices(0, matching, &mut iterator) != 0 {
                return found;
            }
            loop {
                let entry = IOIteratorNext(iterator);
                if entry == 0 {
                    break;
                }
                found.push(Self(entry));
            }
            IOObjectRelease(iterator);
        }
        found
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        // SAFETY: this is the one reference that was handed over.
        unsafe { IOObjectRelease(self.0) };
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Maker {
    Amd,
    Intel,
}

impl Maker {
    /// From the card's name, or its driver's
    fn of(name: &str) -> Option<Self> {
        let is = |maker: &str| name.contains(maker);
        match () {
            () if is("AMD") || is("ATI") || is("Radeon") => Some(Self::Amd),
            () if is("Intel") => Some(Self::Intel),
            () => None,
        }
    }

    /// Its name in the setting `shown_gpus`, and what a card without a name is called
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Amd => ("amd", "AMD GPU"),
            Self::Intel => ("intel", "Intel GPU"),
        }
    }
}

/// The names of the figures, made once
struct Keys {
    statistics: Owned,
    load: Owned,
    memory: Owned,
    temp: Owned,
    watts: Owned,
    clock: Owned,
    memory_clock: Owned,
}

impl Keys {
    fn new() -> Option<Self> {
        Some(Self {
            statistics: Owned::string(STATISTICS)?,
            load: Owned::string("Device Utilization %")?,
            memory: Owned::string("inUseVidMemoryBytes")?,
            temp: Owned::string("Temperature(C)")?,
            watts: Owned::string("Total Power(W)")?,
            clock: Owned::string("Core Clock(MHz)")?,
            memory_clock: Owned::string("Memory Clock(MHz)")?,
        })
    }
}

/// What one update reads of a card, as far as its driver says it
#[derive(Clone, Debug, Default, PartialEq)]
struct Reading {
    /// Percent since the last reading
    load: Option<i64>,
    /// Bytes
    memory: Option<i64>,
    /// Celsius
    temp: Option<i64>,
    watts: Option<i64>,
    /// MHz
    clock: Option<i64>,
    memory_clock: Option<i64>,
}

impl Reading {
    /// <get> answers for a figure. Intel's chip has no memory of its own, and its driver gives neither clocks nor watts
    fn new(maker: Maker, keys: &Keys, get: impl Fn(&Owned) -> Option<i64>) -> Self {
        let amd = |key| get(key).filter(|_| maker == Maker::Amd);
        Self {
            load: get(&keys.load),
            memory: amd(&keys.memory),
            temp: amd(&keys.temp),
            watts: amd(&keys.watts),
            clock: amd(&keys.clock),
            memory_clock: amd(&keys.memory_clock),
        }
    }

    /// A gpu that shows what this first reading has. <memory> is what the card has in all, in bytes
    fn gpu(&self, memory: i64) -> GpuInfo {
        let has_memory = memory > 0 && self.memory.is_some();
        let mut gpu = GpuInfo::new(GpuInfoSupported {
            gpu_utilization: self.load.is_some(),
            gpu_clock: self.clock.is_some(),
            mem_clock: has_memory && self.memory_clock.is_some(),
            pwr_usage: self.watts.is_some(),
            temp_info: self.temp.is_some(),
            mem_total: has_memory,
            mem_used: has_memory,
            ..GpuInfoSupported::default()
        });
        gpu.mem_total = memory;
        gpu.pwr_max_usage = 0; // the highest value seen sets the scale, as with AMD's cards on Linux
        gpu
    }

    /// A figure that is missing this time counts as 0: the card is asleep
    fn store(&self, gpu: &mut GpuInfo, check_temp: bool) {
        let percent = |part: i64, whole: i64| {
            ((part as f64 * 100.0 / whole as f64).round() as i64).clamp(0, 100)
        };
        let has = gpu.supported;
        if has.gpu_utilization {
            gpu.totals.push_back(self.load.unwrap_or(0).clamp(0, 100));
        }
        if has.mem_used {
            gpu.mem_used = self.memory.unwrap_or(0).clamp(0, gpu.mem_total);
            gpu.vram_totals
                .push_back(percent(gpu.mem_used, gpu.mem_total));
        }
        if has.pwr_usage {
            gpu.pwr_usage = self.watts.unwrap_or(0).max(0) * 1000;
            gpu.pwr_max_usage = gpu.pwr_max_usage.max(gpu.pwr_usage);
            gpu.pwr_totals
                .push_back(percent(gpu.pwr_usage, gpu.pwr_max_usage.max(1)));
        }
        if has.temp_info && check_temp {
            gpu.temp.push_back(self.temp.unwrap_or(0).max(0));
        }
        gpu.gpu_clock_speed = self.clock.unwrap_or(0).max(0) as u32;
        gpu.mem_clock_speed = self.memory_clock.unwrap_or(0).max(0);
    }
}

struct Card {
    driver: Entry,
    maker: Maker,
}

impl Card {
    fn read(&self, keys: &Keys) -> Reading {
        let Some(figures) = self.driver.property(&keys.statistics) else {
            return Reading::default();
        };
        Reading::new(self.maker, keys, |key| cf::number_at(&figures, key))
    }
}

/// The state that btop would call `Gpu`
#[derive(Default)]
pub struct GpuCollector {
    pub data: GpuData,
    cards: Vec<Card>,
    keys: Option<Keys>,
}

impl GpuCollector {
    /// The cards of the makers in `shown_gpus`, read once: AMD's first, as on Linux
    pub fn new(cfg: &Config) -> Self {
        let mut collector = Self {
            keys: Keys::new(),
            ..Self::default()
        };
        let (Some(keys), true) = (&collector.keys, crate::shared::gpu_support()) else {
            return collector;
        };
        let (Some(model), Some(class), Some(total)) = (
            Owned::string("model"),
            Owned::string("IOClass"),
            Owned::string("VRAM,totalMB"),
        ) else {
            return collector;
        };
        let shown = cfg.get_s("shown_gpus");
        let mut found = Vec::new();
        for driver in Entry::accelerators() {
            let device = driver.parent();
            let of_device = |key| device.as_ref().and_then(|device| device.property(key));
            let name = of_device(&model).map(|name| device_text(cf::bytes(&name)));
            let name = name.unwrap_or_default();
            let class = driver.property(&class).and_then(|class| cf::text(&class));
            let Some(maker) =
                Maker::of(&name).or_else(|| Maker::of(class.as_deref().unwrap_or("")))
            else {
                continue;
            };
            if !shown.contains(maker.names().0) {
                continue;
            }
            let name = if name.is_empty() {
                maker.names().1.to_string()
            } else {
                name
            };
            let memory = of_device(&total)
                .and_then(|mb| cf::number(&mb))
                .unwrap_or(0)
                << 20;
            let card = Card { driver, maker };
            let reading = card.read(keys);
            if reading == Reading::default() {
                continue;
            }
            let mut gpu = reading.gpu(memory);
            reading.store(&mut gpu, cfg.get_b("check_temp"));
            found.push((card, name, gpu));
        }
        found.sort_by_key(|(card, ..)| card.maker != Maker::Amd);
        for (card, name, gpu) in found {
            collector.cards.push(card);
            collector.data.names.push(name);
            collector.data.gpus.push(gpu);
        }
        collector.sum_up();
        collector
    }

    fn sum_up(&mut self) {
        self.data.pwr_total_max = self.data.gpus.iter().map(|gpu| gpu.pwr_max_usage).sum();
    }

    pub fn collect(&mut self, cfg: &Config, width: i32, no_update: bool) {
        let Some(keys) = self.keys.as_ref().filter(|_| !no_update) else {
            return;
        };
        for (card, gpu) in self.cards.iter().zip(&mut self.data.gpus) {
            card.read(keys).store(gpu, cfg.get_b("check_temp"));
        }
        self.sum_up();
        self.data.finish(width);
    }

    pub fn shutdown(&mut self) {}
}

/// The text in a property of the firmware, which ends with a 0
fn device_text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a driver says, by the names it uses
    fn figures(maker: Maker, says: &[(&str, i64)]) -> Reading {
        let keys = Keys::new().unwrap();
        // SAFETY: the keys are strings.
        let name = |key: &Owned| unsafe { cf::to_string(key.as_ref()) }.unwrap();
        Reading::new(maker, &keys, |key| {
            says.iter().find(|says| says.0 == name(key)).map(|s| s.1)
        })
    }

    #[test]
    fn a_card_of_amd_has_all_figures() {
        let mut says = [
            ("Device Utilization %", 2),
            ("inUseVidMemoryBytes", 1 << 30),
            ("Temperature(C)", 71),
            ("Total Power(W)", 4),
            ("Core Clock(MHz)", 0),
            ("Memory Clock(MHz)", 192),
        ];
        let first = figures(Maker::Amd, &says);
        let mut gpu = first.gpu(8 << 30);
        let has = gpu.supported;
        assert!(has.gpu_utilization && has.temp_info && has.pwr_usage && has.gpu_clock);
        assert!(has.mem_total && has.mem_used && has.mem_clock && !has.mem_utilization);
        first.store(&mut gpu, true);
        assert_eq!((gpu.totals[0], gpu.vram_totals[0]), (2, 13));
        assert_eq!((gpu.pwr_usage, gpu.pwr_totals[0]), (4000, 100));
        assert_eq!(gpu.temp.back(), Some(&71));
        says[3].1 = 1;
        figures(Maker::Amd, &says).store(&mut gpu, false);
        assert_eq!(gpu.pwr_totals, [100, 25], "of the highest so far");
        assert_eq!(gpu.temp.len(), 2, "no temperature is wanted");
        Reading::default().store(&mut gpu, true);
        assert_eq!((gpu.totals.back(), gpu.mem_used), (Some(&0), 0));
    }

    /// Its driver says 0 for memory of its own, and once said -24 MB for the shared one
    #[test]
    fn a_chip_of_intel_has_its_load() {
        let says = [("Device Utilization %", 140), ("inUseVidMemoryBytes", 0)];
        let first = figures(Maker::Intel, &says);
        let mut gpu = first.gpu(1536 << 20);
        let only_load = GpuInfoSupported {
            gpu_utilization: true,
            ..GpuInfoSupported::default()
        };
        assert_eq!(gpu.supported, only_load);
        first.store(&mut gpu, true);
        assert_eq!(gpu.totals, [100]);
    }

    #[test]
    fn makers_are_found_by_name() {
        for (name, maker) in [
            ("AMD Radeon Pro 5500M", Some(Maker::Amd)),
            ("Radeon Pro 560", Some(Maker::Amd)),
            ("Intel UHD Graphics 630", Some(Maker::Intel)),
            ("IntelAccelerator", Some(Maker::Intel)),
            ("AGXAcceleratorG16X", None),
            ("", None),
        ] {
            assert_eq!(Maker::of(name), maker, "{name}");
        }
        assert_eq!(
            device_text(b"Intel UHD Graphics 630\0"),
            "Intel UHD Graphics 630"
        );
    }
}
