// rtop, Apache-2.0; original, not ported.

//! Every row of tests/golden/memnet_draw.tsv (memnet_draw_linux.tsv for a btop without GPU_SUPPORT) is the length and hash of the frames btop v1.4.8's own Mem::draw and
//! Net::draw printed. This makes the same data from the same random numbers as tools/golden/memnet_draw_probe.cpp:
//! keep both in step.
use std::collections::{BTreeMap, VecDeque};

use super::{Draw, Env};
use crate::collect::gpu::{GpuData, GpuInfo};
use crate::collect::mem::{DiskInfo, MemCollector};
use crate::collect::net::{DOWNLOAD, NetCollector, UPLOAD};
use crate::config::Config;
use crate::shared::{GpuInfoSupported, Shared};
use crate::theme::Theme;

pub(super) struct Random(pub(super) u32);

impl Random {
    pub(super) fn below(&mut self, below: i32) -> i32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        ((self.0 >> 8) % below as u32) as i32
    }
    pub(super) fn pick(&mut self, list: &[&'static str]) -> &'static str {
        list[self.below(list.len() as i32) as usize]
    }
    /// A number of up to <bits> bits, from 16 bits at a time
    fn big(&mut self, bits: i32) -> i64 {
        let mut v = 0u64;
        for _ in (0..bits).step_by(16) {
            v = (v << 16) | self.below(1 << 16) as u64;
        }
        let mask = if bits >= 63 {
            (1u64 << 62) - 1
        } else {
            (1u64 << bits) - 1
        };
        (v & mask) as i64
    }
    /// A size of <a> or <b> bits, then a number of that size
    fn big_of(&mut self, a: i32, b: i32) -> i64 {
        let bits = if self.below(2) != 0 { a } else { b };
        self.big(bits)
    }
    fn grow(&mut self, history: &mut VecDeque<i64>, values: i32, bits: i32, max: usize) {
        for _ in 0..values {
            let value = if self.below(5) == 0 {
                0
            } else {
                self.big(bits)
            };
            history.push_back(value);
            if history.len() > max {
                history.pop_front();
            }
        }
    }
    fn grow_percent(&mut self, history: &mut VecDeque<i64>, values: i32, max: usize) {
        for _ in 0..values {
            let value = if self.below(4) == 0 {
                if self.below(2) != 0 { 100 } else { 0 }
            } else {
                i64::from(self.below(101))
            };
            history.push_back(value);
            if history.len() > max {
                history.pop_front();
            }
        }
    }
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(14695981039346656037, |h, c| {
        (h ^ u64::from(c)).wrapping_mul(1099511628211)
    })
}

const MOUNTS: [&str; 7] = [
    "/",
    "swap",
    "/System/Volumes/Data",
    "/Volumes/A",
    "/Volumes/A disk with a long name",
    "/dev",
    "/mnt",
];
const NAMES: [&str; 7] = [
    "root",
    "swap",
    "Data",
    "A",
    "A disk with a long name",
    "dev",
    "mnt",
];

/// The frames of all cases, in the probe's order: case, step, mem box, net box, mouse
/// buttons
fn frames(mut show: impl FnMut(usize, usize, &str, &str, &str)) {
    let mut r = Random(20261228);
    let (mut cfg, mut theme, mut d) = (Config::new(), Theme::new(), Draw::new());
    theme.update_themes();
    for case in 0..400 {
        for key in [
            "show_swap",
            "swap_disk",
            "show_disks",
            "show_io_stat",
            "io_mode",
            "io_graph_combined",
            "mem_graphs",
            "rounded_corners",
            "truecolor",
            "mem_below_net",
            "proc_left",
            "swap_upload_download",
            "net_auto",
            "net_sync",
        ] {
            cfg.set_b(key, r.below(2) != 0);
        }
        cfg.set_b("tty_mode", r.below(8) == 0);
        cfg.set_b("base_10_sizes", r.below(4) == 0);
        cfg.set_b("lowcolor", !cfg.get_b("truecolor"));
        let symbols = ["default", "default", "braille", "block", "tty"];
        cfg.set_s("graph_symbol", r.pick(&["braille", "block", "tty"]));
        cfg.set_s("graph_symbol_mem", r.pick(&symbols));
        cfg.set_s("graph_symbol_net", r.pick(&symbols));
        cfg.set_s("color_theme", r.pick(&["Default", "Default", "TTY"]));
        cfg.set_s("base_10_bitrate", r.pick(&["Auto", "True", "False"]));
        cfg.set_s(
            "io_graph_speeds",
            r.pick(&[
                "",
                "",
                "/:10 swap:5",
                "/Volumes/A:300 x:y /:abc /mnt:99999999999",
            ]),
        );
        cfg.set_i("net_download", 1 + r.below(1000));
        cfg.set_i("net_upload", 1 + r.below(1000));
        let boxes = r.pick(&[
            "cpu mem net proc",
            "mem net",
            "cpu mem net proc gpu0",
            "mem net proc",
            "cpu mem",
            "cpu net proc",
        ]);
        cfg.set_s("shown_boxes", boxes);
        let mut gpus = GpuData::default();
        if boxes.contains("gpu0") {
            gpus.gpus
                .push(GpuInfo::new(GpuInfoSupported::APPLE_SILICON));
            gpus.names.push("Apple M4 Pro GPU".into());
        }
        let (w, h) = [
            (80, 24),
            (80, 36),
            (100, 30),
            (120, 40),
            (125, 49),
            (160, 50),
            (230, 71),
        ][r.below(7) as usize];
        let has_swap = r.below(3) != 0;
        let disk_ios = r.below(5);
        let total_mem = 1 + r.big_of(37, 30) as u64;

        let mut shared = Shared {
            core_count: 8,
            cpu_name: "M4 Pro".into(),
            has_cpu_hz: true,
            got_sensors: true,
            has_swap,
            ..Shared::default()
        };
        shared.update_gpus(&gpus);
        // btop draws no boxes in a terminal smaller than they need: grow it to that
        let [min_w, min_h] = crate::tools::Term::get_min_size(boxes, &shared);
        let (w, h) = (w.max(min_w), h.max(min_h));
        theme.set_theme(&cfg);
        let env = Env {
            cfg: &cfg,
            theme: &theme,
            shared: &shared,
            term_width: w,
            term_height: h,
        };
        d.calc_sizes(&env);

        let mut mem = MemCollector::empty(total_mem, 16384);
        mem.has_swap = has_swap;
        mem.disk_ios = disk_ios;
        for name in [
            "used",
            "available",
            "cached",
            "free",
            "swap_total",
            "swap_used",
            "swap_free",
        ] {
            let value = r.big_of(36, 20) as u64;
            mem.mem.stats.insert(name, value);
        }
        let mut io = [false; 7];
        for (i, mount) in MOUNTS.iter().enumerate() {
            if r.below(3) == 0 {
                continue;
            }
            let name = if r.below(12) == 0 { "" } else { NAMES[i] };
            let mut disk = DiskInfo {
                name: name.into(),
                ..Default::default()
            };
            disk.total = r.big_of(44, 30);
            disk.used = r.big_of(44, 30);
            disk.free = r.big_of(44, 30);
            disk.used_percent = r.below(101);
            disk.free_percent = 100 - disk.used_percent;
            io[i] = *mount != "swap" && r.below(4) != 0;
            mem.mem.disks.insert(mount.to_string(), disk);
        }
        for mount in MOUNTS {
            if r.below(5) != 0 {
                mem.mem.disks_order.push(mount.into());
            }
        }
        if r.below(6) == 0 {
            mem.mem.disks_order.push("/gone".into());
        }

        let mut net = NetCollector::new();
        net.selected_iface = r
            .pick(&["en0", "utun11", "bridge100", "averyverylongifname0"])
            .into();
        net.graph_max[DOWNLOAD] = r.big_of(30, 14) as u64;
        net.graph_max[UPLOAD] = r.big_of(30, 14) as u64;
        net.show_empty = false;
        let selected = net.selected_iface.clone();
        let info = net.current_net.entry(selected).or_default();
        info.ipv4 = r.pick(&["", "192.168.1.20", "198.51.100.107"]).into();
        info.ipv6 = r.pick(&["", "fe80::1122:3344:5566:7788", "::1"]).into();
        info.connected = r.below(4) != 0;
        let bandwidth = r.below(8) != 0;

        let mem_max = (d.mem.width * 2) as usize;
        let net_max = (d.net.width * 2) as usize;
        let first = 1 + r.below((d.mem.width * 2).max(1));
        for step in 0..4 {
            let (redraw, same) = (step == 0, step == 3);
            if !same {
                let more = if redraw { first } else { 1 };
                for name in [
                    "used",
                    "available",
                    "cached",
                    "free",
                    "swap_used",
                    "swap_free",
                ] {
                    r.grow_percent(mem.mem.percent.get_mut(name).unwrap(), more, mem_max);
                }
                for (i, mount) in MOUNTS.iter().enumerate() {
                    if !io[i] {
                        continue;
                    }
                    let disk = mem.mem.disks.get_mut(*mount).unwrap();
                    let bits = if r.below(2) != 0 { 24 } else { 34 };
                    r.grow(&mut disk.io_read, more, bits, mem_max);
                    let bits = if r.below(2) != 0 { 24 } else { 34 };
                    r.grow(&mut disk.io_write, more, bits, mem_max);
                    r.grow_percent(&mut disk.io_activity, more, mem_max);
                }
                let info = net.current_net.get_mut(&net.selected_iface).unwrap();
                for dir in [DOWNLOAD, UPLOAD] {
                    let st = &mut info.stat[dir];
                    st.speed = r.big_of(16, 32) as u64;
                    st.top = r.big(34) as u64;
                    st.total = r.big_of(30, 50) as u64;
                    st.offset = if r.below(5) == 0 { r.big(10) as u64 } else { 0 };
                    if bandwidth {
                        let bits = if r.below(2) != 0 { 14 } else { 30 };
                        r.grow(&mut info.bandwidth[dir], more, bits, net_max);
                    }
                }
            }
            let mem_out = if d.mem.shown {
                d.mem_draw(&env, &mem, redraw, same)
            } else {
                String::new()
            };
            let net_out = if d.net.shown {
                d.net_draw(&env, &net, redraw, same)
            } else {
                String::new()
            };
            let mouse: BTreeMap<_, _> = d.mouse_mappings.iter().collect();
            let mouse: String = mouse
                .iter()
                .map(|(name, at)| {
                    format!("{name} {} {} {} {}\n", at.line, at.col, at.height, at.width)
                })
                .collect();
            show(case, step, &mem_out, &net_out, &mouse);
        }
    }
}

#[test]
fn every_byte_is_btops() {
    // btop draws the gpu box, and so the others, by whether it was built with GPU_SUPPORT: on Linux it is not on
    // aarch64. Nothing else differs: Linux's btop built with it prints the macOS recording byte for byte
    // (tools/golden/linux.sh)
    let recorded = if crate::shared::gpu_support() {
        include_str!("../tests/golden/memnet_draw.tsv")
    } else {
        include_str!("../tests/golden/memnet_draw_linux.tsv")
    };
    let mut rows = recorded.lines();
    let (mut count, mut wrong) = (0, Vec::new());
    frames(|case, step, mem, net, mouse| {
        let got = format!(
            "{case}\t{step}\t{}\t{:016x}\t{}\t{:016x}\t{:016x}",
            mem.len(),
            hash(mem),
            net.len(),
            hash(net),
            hash(mouse)
        );
        let btop = rows.next().unwrap_or("nothing");
        count += 1;
        if got != btop {
            wrong.push(format!("btop {btop}\n  rtop {got}"));
        }
    });
    assert_eq!((count, rows.next()), (1600, None));
    // See a frame: tools/golden/build.sh BTOP_SRC CASE STEP mem, and RTOP_FRAME="CASE STEP" cargo test memnet_golden::print_frame -- --ignored
    assert!(
        wrong.is_empty(),
        "{} of {count} frames differ:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(12)].join("\n")
    );
}

#[test]
#[ignore = "a tool: prints the frames named in RTOP_FRAME to look into a mismatch"]
fn print_frame() {
    let wanted = std::env::var("RTOP_FRAME").unwrap();
    frames(|case, step, mem, net, mouse| {
        if format!("{case} {step}") == wanted {
            println!("FRAME{mem}\nNET\n{net}\n{mouse}");
        }
    });
}
