//! The Linux cpu collector on written `/proc` and `/sys` trees. The expected values follow btop v1.4.8's code; the
//! screens of both programs on the same trees are compared in a container.

use super::*;

/// A tree of files that goes away with the test
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rtop-linux-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn put(&self, path: &str, text: &str) -> &Self {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        self
    }

    fn collector(&self, cores: usize, cfg: &Config) -> CpuCollector {
        CpuCollector::with_root(self.0.clone(), cores, cfg, 100)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn config() -> Config {
    let mut cfg = Config::new();
    cfg.set_b("show_battery", true);
    cfg
}

fn last(history: &std::collections::VecDeque<i64>) -> i64 {
    history[history.len() - 1]
}

#[test]
fn percent_of_the_time_between_two_reads() {
    let (mut cpu, mut old) = (
        CpuInfo::new(2),
        OldTimes {
            core_totals: vec![0; 2],
            core_idles: vec![0; 2],
            ..Default::default()
        },
    );
    let first = "cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 5 0 5 40 0 0 0 0 0 0\ncpu1 5 0 5 40 0 0 0 0 0 0\nintr 1\n";
    // guest (fields 9 and 10) is left out of the total, iowait counts as idle
    let second = "cpu  60 0 30 100 10 0 0 0 7 0\ncpu0 55 0 25 40 0 0 0 0 7 0\ncpu1 5 0 5 60 10 0 0 0 0 0\nintr 1\n";
    add_stat(&mut cpu, &mut old, first, 2, 100).unwrap();
    add_stat(&mut cpu, &mut old, second, 2, 100).unwrap();
    assert_eq!(last(&cpu.cpu_percent["total"]), 70);
    assert_eq!(last(&cpu.cpu_percent["user"]), 50);
    assert_eq!(last(&cpu.cpu_percent["system"]), 20);
    assert_eq!(last(&cpu.cpu_percent["iowait"]), 10);
    assert_eq!(last(&cpu.cpu_percent["guest"]), 7);
    assert_eq!(last(&cpu.core_percent[0]), 100);
    assert_eq!(last(&cpu.core_percent[1]), 0);
}

#[test]
fn offline_and_new_cores() {
    let mut cpu = CpuInfo::new(4);
    let mut old = OldTimes {
        core_totals: vec![0; 4],
        core_idles: vec![0; 4],
        ..Default::default()
    };
    // cpu1 and cpu3 are offline: zeros for both
    let stat = "cpu  4 0 0 4\ncpu0 1 0 0 1\ncpu2 1 0 0 1\nintr 1\n";
    add_stat(&mut cpu, &mut old, stat, 4, 100).unwrap();
    let values: Vec<_> = cpu.core_percent.iter().map(last).collect();
    assert_eq!(values, [50, 0, 50, 0]);
    // a core past the count btop started with
    let stat = "cpu  4 0 0 4\ncpu0 1 0 0 1\ncpu5 1 0 0 1\n";
    add_stat(&mut cpu, &mut old, stat, 4, 100).unwrap();
    assert_eq!(cpu.core_percent.len(), 6);
    assert_eq!(add_stat(&mut cpu, &mut old, "intr 1\n", 4, 100), None);
}

#[test]
fn name_from_cpuinfo_or_the_devices() {
    let tree = Tree::new("name");
    tree.put(
        "proc/cpuinfo",
        "processor\t: 0\nmodel name\t: Intel(R) Core(TM) i7-8700K CPU @ 3.70GHz\n",
    );
    assert_eq!(cpu_name(&tree.0), "i7-8700K");
    tree.put("proc/cpuinfo", "processor\t: 0\nBogoMIPS\t: 48.00\n");
    assert_eq!(cpu_name(&tree.0), "");
    tree.put("sys/devices/armv8_cortex_a72/type", "8");
    assert_eq!(cpu_name(&tree.0), "Cortex A72");
}

#[test]
fn frequency_in_every_mode() {
    let tree = Tree::new("freq");
    for (core, khz) in [(0, "2400000"), (1, "800000"), (2, "3600000")] {
        let path = format!("sys/devices/system/cpu/cpufreq/policy{core}/scaling_cur_freq");
        tree.put(&path, &format!("{khz}\n"));
    }
    let mut cpu = tree.collector(3, &config());
    for (mode, shown) in [
        ("first", "2.4 GHz"),
        ("average", "2.3 GHz"),
        ("highest", "3.6 GHz"),
        ("lowest", "800 MHz"),
        ("range", "800 MHz - 3.6 GHz"),
    ] {
        assert_eq!(cpu.get_cpu_hz(mode), shown, "{mode}");
    }
    assert_eq!(normalize_frequency(10_000.0), "10 GHz");
    assert_eq!(normalize_frequency(1_200_000.0), "1.2 THz");
}

#[test]
fn frequency_from_cpuinfo_and_giving_up() {
    let tree = Tree::new("mhz");
    tree.put(
        "proc/cpuinfo",
        "processor\t: 0\ncpu family\t: 6\ncpu MHz\t\t: 2100.000\n",
    );
    let mut cpu = tree.collector(1, &config());
    assert_eq!(cpu.cpu_hz, "2.1 GHz");
    tree.put("proc/cpuinfo", "processor\t: 0\n");
    for _ in 0..5 {
        assert_eq!(cpu.get_cpu_hz("first"), "");
    }
    tree.put("proc/cpuinfo", "processor\t: 0\ncpu MHz\t\t: 2100.000\n");
    assert_eq!(cpu.get_cpu_hz("first"), "", "btop stops asking after 5");
}

fn coretemp(tree: &Tree) {
    let dir = "sys/class/hwmon/hwmon0";
    tree.put(&format!("{dir}/name"), "coretemp\n");
    for (id, label, temp) in [
        (1, "Package id 0", "45000"),
        (2, "Core 0", "41000"),
        (3, "Core 10", "43000"),
        (4, "Core 2", "42000"),
    ] {
        tree.put(&format!("{dir}/temp{id}_label"), label);
        tree.put(&format!("{dir}/temp{id}_input"), temp);
        tree.put(&format!("{dir}/temp{id}_crit"), "100000");
    }
}

#[test]
fn coretemp_sensors_and_core_map() {
    let tree = Tree::new("coretemp");
    coretemp(&tree);
    // 6 threads of 3 cores, each core twice
    let cpuinfo: String = (0..6)
        .map(|i| format!("processor\t: {i}\ncore id\t\t: {}\n\n", i % 3))
        .collect();
    tree.put("proc/cpuinfo", &cpuinfo);
    let cfg = config();
    let mut cpu = tree.collector(6, &cfg);
    assert!(cpu.got_sensors && !cpu.cpu_temp_only);
    assert_eq!(cpu.cpu_sensor, "coretemp/Package id 0");
    // by name, then by length
    assert_eq!(
        cpu.core_sensors,
        ["coretemp/Core 0", "coretemp/Core 2", "coretemp/Core 10"]
    );
    cpu.collect(&cfg, 100, false);
    assert_eq!(cpu.cpu.temp_max, 100);
    let temps: Vec<_> = cpu.cpu.temp.iter().map(last).collect();
    assert_eq!(temps, [45, 41, 42, 43, 41, 42, 43]);
}

#[test]
fn core_map_guessed_and_custom() {
    let sorted = |map: HashMap<i32, i32>| {
        let mut map: Vec<_> = map.into_iter().collect();
        map.sort_unstable();
        map
    };
    assert_eq!(
        sorted(core_mapping(b"", 4, 2, "")),
        [(0, 0), (1, 0), (2, 1), (3, 1)]
    );
    let half = b"processor : 0\ncore id : 0\nprocessor : 1\ncore id : 1\n";
    assert_eq!(
        sorted(core_mapping(half, 4, 2, "")),
        [(0, 0), (1, 1), (2, 0), (3, 1)]
    );
    assert_eq!(
        sorted(core_mapping(half, 4, 2, "0:1 9:1 1:3 junk 2:x 3:0")),
        [(0, 1), (1, 1), (2, 0), (3, 1)]
    );
}

#[test]
fn thermal_zones_and_the_custom_sensor() {
    let tree = Tree::new("thermal");
    for (zone, kind, temp) in [(0, "acpitz", "30000"), (1, "cpu-thermal", "55000")] {
        let dir = format!("sys/class/thermal/thermal_zone{zone}");
        tree.put(&format!("{dir}/type"), kind);
        tree.put(&format!("{dir}/temp"), temp);
    }
    tree.put(
        "sys/class/thermal/thermal_zone1/trip_point_0_temp",
        "110000",
    );
    tree.put(
        "sys/class/thermal/thermal_zone1/trip_point_0_type",
        "critical",
    );
    let mut cfg = config();
    let mut cpu = tree.collector(2, &cfg);
    assert!(cpu.got_sensors && cpu.cpu_temp_only && cpu.core_mapping.is_empty());
    cpu.collect(&cfg, 100, false);
    assert_eq!((last(&cpu.cpu.temp[0]), cpu.cpu.temp_max), (55, 110));
    cfg.set_s("cpu_sensor", "thermal0/acpitz");
    cpu.collect(&cfg, 100, false);
    assert_eq!((last(&cpu.cpu.temp[0]), cpu.cpu.temp_max), (30, 95));
}

#[test]
fn battery_with_energy_and_with_charge() {
    let tree = Tree::new("battery");
    let dir = "sys/class/power_supply/BAT0";
    for (name, text) in [
        ("type", "Battery"),
        ("present", "1"),
        ("status", "Discharging"),
        ("energy_now", "30000000"),
        ("energy_full", "60000000"),
        ("power_now", "15000000"),
    ] {
        tree.put(&format!("{dir}/{name}"), text);
    }
    tree.put("sys/class/power_supply/AC/type", "Mains");
    let cpu = tree.collector(1, &config());
    assert_eq!(
        cpu.current_bat,
        Battery {
            percent: 50,
            watts: 15.0,
            seconds: 7200,
            status: "discharging"
        }
    );

    let tree = Tree::new("charge");
    let dir = "sys/class/power_supply/BAT1";
    for (name, text) in [
        ("type", "Battery"),
        ("present", "1"),
        ("status", "Charging"),
        ("capacity", "75"),
        ("charge_now", "3000000"),
        ("charge_full", "4000000"),
        ("current_now", "2000000"),
        ("voltage_now", "12000000"),
    ] {
        tree.put(&format!("{dir}/{name}"), text);
    }
    let cpu = tree.collector(1, &config());
    assert_eq!(
        cpu.current_bat,
        Battery {
            percent: 75,
            watts: 24.0,
            seconds: 1800,
            status: "charging"
        }
    );
    assert!(!Tree::new("none").collector(1, &config()).has_battery);
}

#[test]
fn watts_from_the_energy_counter() {
    let tree = Tree::new("rapl");
    tree.put(RAPL, "1000000\n");
    let mut cpu = tree.collector(1, &config());
    assert!(cpu.supports_watts);
    cpu.old_energy_at -= std::time::Duration::from_secs(2);
    let start = cpu.old_energy_at;
    tree.put(RAPL, "31000000\n");
    let watts = cpu.watts();
    // 30 J in the 2 s and what this test took, which on a busy machine can be long
    let least = 30.0 / start.elapsed().as_secs_f32() - 0.01;
    assert!((least..=15.0).contains(&watts), "{watts}, at least {least}");
    assert!(!Tree::new("norapl").collector(1, &config()).supports_watts);
}

#[test]
fn cpuset_and_container() {
    let tree = Tree::new("cpuset");
    assert_eq!(active_cpus(&tree.0, 3), [0, 1, 2]);
    tree.put("sys/fs/cgroup/cpuset.cpus.effective", "0-2,5,7-8\n");
    assert_eq!(active_cpus(&tree.0, 9), [0, 1, 2, 5, 7, 8]);
    assert_eq!(detect_container(&tree.0), None);
    tree.put("run/systemd/container", "lxc\n");
    assert_eq!(detect_container(&tree.0).as_deref(), Some("lxc"));
    tree.put(".dockerenv", "");
    assert_eq!(detect_container(&tree.0).as_deref(), Some("docker"));
}

#[test]
fn double_to_long_as_each_machine_does_it() {
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    for (value, x86_64, arm64) in [
        (3600.0, 3600, 3600),
        (-3600.9, -3600, -3600),
        (-TWO_63, i64::MIN, i64::MIN),
        (TWO_63, i64::MIN, i64::MAX),
        (1e300, i64::MIN, i64::MAX),
        (-1e300, i64::MIN, i64::MIN),
        (f64::INFINITY, i64::MIN, i64::MAX),
        (f64::NEG_INFINITY, i64::MIN, i64::MIN),
        (f64::NAN, i64::MIN, 0),
    ] {
        assert_eq!(long_x86_64(value), x86_64, "x86_64 {value}");
        assert_eq!(long_arm64(value), arm64, "arm64 {value}");
    }
    for (value, x86_64) in [
        (73.0, 73),
        (-2_147_483_648.0, i32::MIN),
        (2_147_483_647.0, i32::MAX),
        (2_147_483_648.0, i32::MIN),
        (f64::INFINITY, i32::MIN),
        (f64::NAN, i32::MIN),
    ] {
        assert_eq!(int_x86_64(value), x86_64, "x86_64 int {value}");
    }
}

/// A battery that reports no power, or no current: the division gives inf, or NaN with nothing left either
#[test]
fn battery_time_with_a_zero_reading() {
    for (kind, rate, status) in [
        ("energy", "power_now", "Discharging"),
        ("charge", "current_now", "Discharging"),
        ("energy", "power_now", "Charging"),
        ("charge", "current_now", "Charging"),
    ] {
        for now in ["0", "1000"] {
            let tree = Tree::new(&format!("zero-{kind}-{status}-{now}"));
            let bat = |name: &str| format!("sys/class/power_supply/BAT0/{name}");
            tree.put(&bat("type"), "Battery\n")
                .put(&bat("present"), "1\n")
                .put(&bat("status"), status)
                .put(&bat("capacity"), "50\n")
                .put(&bat(&format!("{kind}_now")), now)
                .put(&bat(&format!("{kind}_full")), now)
                .put(&bat(rate), "0\n")
                .put(&bat("voltage_now"), "12000000\n");
            // to empty it is now / 0, to full (full - now) / 0
            let nan = status == "Charging" || now == "0";
            let expected = match (cfg!(target_arch = "x86_64"), nan) {
                (true, _) => i64::MIN,
                (false, true) => 0,
                (false, false) => i64::MAX,
            };
            let cpu = tree.collector(1, &config());
            assert_eq!(cpu.current_bat.seconds, expected, "{kind} {status} {now}");
        }
    }
}

#[test]
fn cpuinfo_is_read_no_further_than_the_frequency() {
    let mut data: &[u8] = b"processor\t: 0\ncpu family\t: 6\ncpu MHz\t\t: 800.500\nflags\t: fpu\n";
    assert_eq!(cpuinfo_mhz(&mut data), 800.5);
    assert_eq!(data, b"flags\t: fpu\n");
    // as btop's stream reads it: a line with no space runs into the next, and the first line is not looked at
    assert_eq!(cpuinfo_mhz(&b"\ncpu\nMHz :\n1200\n"[..]), 0.0);
    assert_eq!(cpuinfo_mhz(&b"\ncpux\n\tx Mhz\t: 1200\n"[..]), 1200.0);
    assert_eq!(cpuinfo_mhz(&b"cpu MHz : 1200\n"[..]), 0.0);
}

#[test]
fn a_truncated_cpuinfo_line() {
    for text in ["\ncpu MHz", "\ncpu MHz\t:", "\ncpu M", "\nc", ""] {
        assert_eq!(cpuinfo_mhz(text.as_bytes()), 0.0, "{text:?}");
    }
    let mut cursor = Cursor::new(b"cpu");
    cursor.pos = 4;
    assert_eq!(cursor.number(true), None);
}
