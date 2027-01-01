// Port of Proc::proc_info and Proc::detail_container from btop_shared.hpp, namespace Proc from btop_shared.cpp, and the
// parts of Proc::collect that are the same on every system (btop v1.4.8)
// Copyright 2021 Aristocratos, 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! What the process collectors gather, on every system, its order, the filter, the tree and the detail view.

use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;

use crate::config::Config;
use crate::regex::{Grammar, Regex, TooComplex};
use crate::tools::{Humanize, byte_order, digits, floating_humanizer, s_contains_ic, sec_to_dhms};

/// The state of a process that died while the list is paused
pub const DEAD: u8 = b'X';

/// btop's `Proc::proc_info`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub cmd: String,
    pub threads: u64,
    pub user: Rc<str>,
    pub mem: u64,
    /// Percent of the cpu since the last update, and since the process started
    pub cpu_p: f64,
    pub cpu_c: f64,
    pub state: u8,
    pub p_nice: i64,
    pub ppid: u32,
    /// Start time in microseconds since 1970 (Linux: in ticks since boot), and cpu time used in the system's own unit
    pub cpu_s: u64,
    pub cpu_t: u64,
    /// Age in seconds when it died in a paused list
    pub death_time: u64,
    /// The program in <cmd>, set when the tree shows it
    pub short_cmd: String,
    /// The tree's lines in front of it
    pub prefix: String,
    pub depth: usize,
    /// Its row in the tree. The length of the list when the tree does not show it
    pub tree_index: usize,
    pub collapsed: bool,
    pub filtered: bool,
}

/// btop's `Proc::sort_vector`. The comment in btop.conf calls two of them "program" and "arguments", which sort nothing
pub const SORT_VECTOR: [&str; 8] = [
    "pid",
    "name",
    "command",
    "threads",
    "user",
    "memory",
    "cpu direct",
    "cpu lazy",
];

/// `sort_by`, which needs room for the whole list again, some 200 bytes for each process: in every update, on whatever core
/// the thread is then, so that malloc keeps the freed pages for every core (macOS on Intel). Here the places are sorted, and
/// then each process goes to its own. Equal ones keep their order too
fn sort_places(procs: &mut [ProcInfo], order: impl Fn(&ProcInfo, &ProcInfo) -> Ordering) {
    let mut places: Vec<u32> = (0..procs.len() as u32).collect();
    places.sort_by(|&a, &b| order(&procs[a as usize], &procs[b as usize]));
    for first in 0..places.len() {
        let mut at = first;
        loop {
            let from = std::mem::replace(&mut places[at], at as u32) as usize;
            if from == first {
                break;
            }
            procs.swap(at, from);
            at = from;
        }
    }
}

/// btop's `proc_sorter`: numbers from high to low, texts from a to z, unless <reverse>
pub fn proc_sorter(procs: &mut [ProcInfo], sorting: &str, reverse: bool, tree: bool) {
    // without ticks between two updates all are NaN or the most, which btop leaves as they are
    if sorting == "cpu direct" && procs.iter().any(|p| p.cpu_p.is_nan()) {
        return;
    }
    let order = |a: &ProcInfo, b: &ProcInfo| match sorting {
        "pid" => b.pid.cmp(&a.pid),
        "name" => byte_order(&a.name, &b.name),
        "command" => byte_order(&a.cmd, &b.cmd),
        "threads" => b.threads.cmp(&a.threads),
        "user" => byte_order(&a.user, &b.user),
        "memory" => b.mem.cmp(&a.mem),
        "cpu direct" => b.cpu_p.total_cmp(&a.cpu_p),
        // one NaN among numbers is possible here, and sort_by panics without a total order
        "cpu lazy" => b.cpu_c.total_cmp(&a.cpu_c),
        _ => Ordering::Equal,
    };
    sort_places(
        procs,
        |a, b| if reverse { order(b, a) } else { order(a, b) },
    );

    //* When sorting with "cpu lazy" push processes over threshold cpu usage to the front regardless of cumulative usage
    if !tree && !reverse && sorting == "cpu lazy" {
        let (mut max, mut target) = (10.0, 30.0);
        let (mut moved, mut offset) = (0, 0);
        for i in 0..procs.len() {
            let cpu = procs[i].cpu_p;
            if i <= 5 && cpu > max {
                max = cpu;
            } else if i == 6 {
                target = if max > 30.0 { max } else { 10.0 };
            }
            if i == offset && cpu > 30.0 {
                offset += 1;
            } else if cpu > target {
                procs[offset..=i].rotate_right(1);
                moved += 1;
                if moved > 10 {
                    break;
                }
            }
        }
    }
}

/// The text of `proc_filter`. One that starts with '!' is a regular expression
#[derive(Default)]
pub struct Filter {
    text: String,
    regex: Option<Regex>,
}

impl Filter {
    fn new(text: &str, grammar: Grammar) -> Self {
        let pattern = text.strip_prefix('!');
        Self {
            text: text.to_string(),
            regex: pattern.and_then(|pattern| Regex::new(pattern, grammar)),
        }
    }

    /// btop's `matches_filter`
    fn matches(&self, p: &ProcInfo) -> bool {
        match (self.text.as_str(), &self.regex) {
            ("" | "!", _) => true,
            (_, Some(regex)) => {
                let search = || {
                    Ok::<_, TooComplex>(
                        regex.search(digits(p.pid, &mut [0; 10]))?
                            || regex.search(&p.name)?
                            || regex.matches(&p.cmd)?
                            || regex.search(&p.user)?,
                    )
                };
                search().unwrap_or(false)
            }
            // not a valid expression, or not finished yet
            (text, None) if text.starts_with('!') => false,
            (text, None) => {
                digits(p.pid, &mut [0; 10]).contains(text)
                    || s_contains_ic(&p.name, text)
                    || s_contains_ic(&p.cmd, text)
                    || s_contains_ic(&p.user, text)
            }
        }
    }
}

/// btop's `Proc::detail_container`: the process of the detail view
#[derive(Clone, Debug)]
pub struct Detailed {
    pub last_pid: u32,
    pub entry: ProcInfo,
    pub elapsed: String,
    pub parent: String,
    pub status: &'static str,
    pub io_read: String,
    pub io_write: String,
    pub memory: String,
    /// The memory graph's 100 %
    pub first_mem: i64,
    pub cpu_percent: VecDeque<i64>,
    pub mem_bytes: VecDeque<i64>,
}

impl Default for Detailed {
    fn default() -> Self {
        Self {
            last_pid: 0,
            entry: ProcInfo::default(),
            elapsed: String::new(),
            parent: String::new(),
            status: "",
            io_read: String::new(),
            io_write: String::new(),
            memory: String::new(),
            first_mem: -1,
            cpu_percent: VecDeque::new(),
            mem_bytes: VecDeque::new(),
        }
    }
}

/// What the detail view needs beside the processes
pub struct DetailSource {
    pub core_count: i32,
    pub total_mem: u64,
    /// Values the histories keep: the box's width
    pub width: i32,
    pub now_seconds: u64,
    /// What a process's start time counts
    pub units_per_second: u64,
    pub status: fn(u8) -> &'static str,
    /// KiB of memory as Linux's smaps tells it, to show instead of the list's
    pub smaps: Option<u64>,
    /// Bytes read from and written to disks, when the system tells them
    pub io: (Option<u64>, Option<u64>),
}

/// btop's `Proc::collapse`, `expand`, `toggle_children` and `collapse_all`: what the keys want of the next tree
#[derive(Clone, Debug, Default)]
pub struct Requests {
    pub collapse: Option<u32>,
    pub expand: Option<u32>,
    pub toggle_children: Option<u32>,
    pub collapse_all: bool,
}

/// What changed in the settings since the last collect
#[derive(Clone, Copy, Debug)]
pub struct Changes {
    /// The order, or the filter
    sorted: bool,
    tree_mode: bool,
    /// The filter must be applied again
    pub filter: bool,
}

/// A process in the tree, by its place in the list
struct TreeProc {
    at: usize,
    children: Vec<TreeProc>,
}

/// What a replay (replay.rs) says beside the list
#[derive(Clone, Copy, Debug)]
pub struct Replayed {
    pub core_count: i32,
    /// A line of the fixture came since the last collect, or only its list once more
    pub new_line: bool,
    pub new_list: bool,
}

/// The list of processes that every system's collector fills, and what btop's `Proc::collect` does with it
#[derive(Default)]
pub struct ProcList {
    pub procs: Vec<ProcInfo>,
    pub detailed: Detailed,
    pub requests: Requests,
    /// The box must be drawn anew
    pub redraw: bool,
    /// The selection must follow its process to another row
    pub locate_selection: bool,
    /// Processes in the list that are not shown
    pub filter_found: usize,
    /// The list comes from a replay's fixture
    pub replayed: Option<Replayed>,
    /// Which expressions the filter takes
    pub grammar: Grammar,
    sorting: String,
    reverse: bool,
    filter: Filter,
    tree: bool,
}

impl ProcList {
    /// btop's `Proc::numpids`: the processes shown
    pub fn numpids(&self) -> i32 {
        self.procs.len() as i32 - self.filter_found as i32
    }

    /// Take over the settings, at the start of a collect
    pub fn settings(&mut self, cfg: &Config) -> Changes {
        let (sorting, reverse) = (cfg.get_s("proc_sorting"), cfg.get_b("proc_reversed"));
        let (filter, tree) = (cfg.get_s("proc_filter"), cfg.get_b("proc_tree"));
        let changes = Changes {
            filter: filter != self.filter.text,
            sorted: sorting != self.sorting
                || reverse != self.reverse
                || filter != self.filter.text,
            tree_mode: tree != self.tree,
        };
        if changes.filter {
            self.filter = Filter::new(filter, self.grammar);
        }
        if changes.sorted {
            self.sorting = sorting.to_string();
            self.reverse = reverse;
        }
        self.tree = tree;
        changes
    }

    /// `Proc::collect` in a replay: nothing is read, the rest is as ever
    pub fn replay(&mut self, cfg: &Config, no_update: bool, source: &DetailSource) {
        let Some(replayed) = self.replayed.as_mut() else {
            return;
        };
        let new_line = std::mem::take(&mut replayed.new_line);
        let new_list = std::mem::take(&mut replayed.new_list);
        let mut changes = self.settings(cfg);
        changes.filter |= new_list;
        changes.sorted |= new_list;
        let pids: HashSet<u32> = self.procs.iter().map(|p| p.pid).collect();
        if cfg.get_b("show_detailed") {
            let pid = cfg.get_i("detailed_pid") as u32;
            if new_line && !pids.contains(&pid) {
                self.details_dead();
            } else if new_line || pid != self.detailed.last_pid {
                self.collect_details(cfg, pid, source);
            }
        }
        self.arrange(cfg, changes, no_update, |pid| pids.contains(&pid));
    }

    /// btop's `_collect_details`
    pub fn collect_details(&mut self, cfg: &Config, pid: u32, source: &DetailSource) {
        let Some(entry) = self.procs.iter().find(|p| p.pid == pid) else {
            return;
        };
        if pid != self.detailed.last_pid {
            self.detailed = Detailed {
                last_pid: pid,
                ..Default::default()
            };
        }
        let d = &mut self.detailed;
        d.entry = entry.clone();

        //? Update cpu percent deque for process cpu graph
        if !cfg.get_b("proc_per_core") {
            d.entry.cpu_p *= f64::from(source.core_count);
        }
        let width = source.width.max(0) as usize;
        let push = |history: &mut VecDeque<i64>, value| {
            history.push_back(value);
            while history.len() > width {
                history.pop_front();
            }
        };
        push(
            &mut d.cpu_percent,
            (d.entry.cpu_p.round() as i64).clamp(0, 100),
        );

        //? Process runtime
        let seconds = if d.entry.state == DEAD {
            d.entry.death_time
        } else {
            source
                .now_seconds
                .wrapping_sub(d.entry.cpu_s / source.units_per_second)
        };
        d.elapsed = sec_to_dhms(seconds, false, false);
        if d.elapsed.len() > 8 {
            d.elapsed.truncate(d.elapsed.len() - 3);
        }

        //? Get parent process name
        if d.parent.is_empty()
            && let Some(parent) = self.procs.iter().find(|p| p.pid == d.entry.ppid)
        {
            d.parent.clone_from(&parent.name);
        }

        //? Expand process status from single char to explanative string
        d.status = (source.status)(d.entry.state);

        let mem = source.smaps.map_or(d.entry.mem, |kib| kib << 10) as i64;
        push(&mut d.mem_bytes, mem);
        let (value, start) = source.smaps.map_or((d.entry.mem, 0), |kib| (kib, 1));
        let how = Humanize {
            start,
            ..Default::default()
        };
        d.memory = floating_humanizer(cfg, value, how);
        if d.first_mem == -1 || d.first_mem < mem / 2 || d.first_mem > mem.wrapping_mul(4) {
            d.first_mem = (mem as u64).wrapping_mul(2).min(source.total_mem) as i64;
            self.redraw = true;
        }
        let (read, written) = source.io;
        for (bytes, shown) in [(read, &mut d.io_read), (written, &mut d.io_write)] {
            if let Some(bytes) = bytes {
                *shown = floating_humanizer(cfg, bytes, Humanize::default());
            }
        }
    }

    /// The process of the detail view is gone
    pub fn details_dead(&mut self) {
        if self.detailed.status != "Dead" {
            self.detailed.status = "Dead";
            self.redraw = true;
        }
    }

    /// Filter, sort and build the tree: the part of `Proc::collect` after "Collection done". <is_found> tells whether
    /// the last update saw a pid
    pub fn arrange(
        &mut self,
        cfg: &Config,
        changes: Changes,
        no_update: bool,
        is_found: impl Fn(u32) -> bool,
    ) {
        let pause = cfg.get_b("pause_proc_list");
        if let (false, Some(regex)) = (no_update, &self.filter.regex) {
            regex.next_round();
        }

        //* Match filter if defined
        if changes.filter {
            self.filter_found = 0;
            let filter = (!self.tree && !self.filter.text.is_empty()).then_some(&self.filter);
            for p in &mut self.procs {
                p.filtered = filter.is_some_and(|f| !f.matches(p));
                self.filter_found += usize::from(p.filtered);
            }
        }

        //* Sort processes
        if changes.sorted || changes.tree_mode || (!no_update && !pause) {
            proc_sorter(&mut self.procs, &self.sorting, self.reverse, self.tree);
        }

        //* Generate tree view if enabled
        if self.tree && (!no_update || changes.filter || changes.sorted) {
            self.arrange_tree(cfg, changes, no_update, pause, is_found);
        }
    }

    fn arrange_tree(
        &mut self,
        cfg: &Config,
        changes: Changes,
        no_update: bool,
        pause: bool,
        is_found: impl Fn(u32) -> bool,
    ) {
        let requests = std::mem::take(&mut self.requests);
        let mut asked = false;
        if let Some(pid) = requests.toggle_children
            && self.procs.iter().any(|p| p.pid == pid)
        {
            for p in self.procs.iter_mut().filter(|p| p.ppid == pid) {
                p.collapsed = !p.collapsed;
            }
            asked = true;
        }
        if let Some(pid) = requests.collapse.or(requests.expand)
            && let Some(p) = self.procs.iter_mut().find(|p| p.pid == pid)
        {
            p.collapsed = if requests.collapse == requests.expand {
                !p.collapsed
            } else {
                requests.collapse.is_some()
            };
            asked = true;
        }
        if requests.collapse_all {
            toggle_tree_collapse(&mut self.procs);
            asked = true;
        }
        self.locate_selection = asked && cfg.get_i("proc_selected") > 0;

        if changes.filter || !self.filter.text.is_empty() {
            self.filter_found = 0;
        }
        if !pause {
            for p in &mut self.procs {
                if !is_found(p.ppid) {
                    p.ppid = 0;
                }
            }
        }

        //? Stable sort to retain selected sorting among processes with the same parent
        sort_places(&mut self.procs, |a, b| a.ppid.cmp(&b.ppid));
        let Some(root) = self.procs.first().map(|p| p.ppid) else {
            return;
        };
        if changes.tree_mode {
            auto_collapse_oversized(&mut self.procs, cfg.get_i("proc_tree_auto_collapse"));
        }

        //? Start recursive iteration over processes with the lowest shared parent pids
        let mut tree = Vec::new();
        let mut generator = TreeGen {
            procs: &mut self.procs,
            filter: &self.filter,
            filter_found: &mut self.filter_found,
            no_update,
            should_filter: changes.filter || !self.filter.text.is_empty(),
            aggregate: cfg.get_b("proc_aggregate"),
            root,
        };
        for at in children(generator.procs, root) {
            tree.push(generator.generate(at, 0, false, false));
        }

        //? Recursive sort over tree structure to account for collapsed processes in the tree
        let sorting = if pause && !(changes.sorted || changes.tree_mode) {
            ""
        } else {
            &self.sorting
        };
        let hidden = self.procs.len();
        tree_sort(
            &mut tree,
            &mut self.procs,
            (sorting, self.reverse),
            &mut 0,
            hidden,
        );

        //? Recursive construction of ASCII tree prefixes
        let last = tree.len().saturating_sub(1);
        for (at, branch) in tree.iter().enumerate() {
            collect_prefixes(branch, &mut self.procs, at == last, &mut String::new());
        }

        //? Final sort based on tree index
        sort_places(&mut self.procs, |a, b| a.tree_index.cmp(&b.tree_index));
    }
}

/// The places of the processes with this parent, in a list sorted by parent
fn children(procs: &[ProcInfo], parent: u32) -> Range<usize> {
    let start = procs.partition_point(|p| p.ppid < parent);
    let count = procs[start..].iter().take_while(|p| p.ppid == parent);
    start..start + count.count()
}

/// The arguments of btop's `_tree_gen` that stay the same
struct TreeGen<'a> {
    procs: &'a mut [ProcInfo],
    filter: &'a Filter,
    filter_found: &'a mut usize,
    no_update: bool,
    /// Also when nothing changed but there is a filter
    should_filter: bool,
    aggregate: bool,
    /// The parent of the first ones
    root: u32,
}

impl TreeGen<'_> {
    /// btop's `_tree_gen`: the process at <at> with its children, their values added to it when it hides them
    fn generate(
        &mut self,
        at: usize,
        mut depth: usize,
        collapsed: bool,
        mut found: bool,
    ) -> TreeProc {
        let p = &mut self.procs[at];
        let mut filtering = false;

        //? If filtering, include children of matching processes
        if !found && self.should_filter {
            if self.filter.matches(p) {
                found = true;
                depth = 0;
            } else {
                filtering = true;
                p.filtered = true;
                *self.filter_found += 1;
            }
        } else {
            p.filtered = false;
        }
        p.depth = depth;

        //? Try to find name of the binary file and append to program name if not the same
        if !collapsed && !filtering && p.short_cmd.is_empty() {
            let program = p.cmd.split(' ').next().unwrap_or("");
            p.short_cmd = program.rsplit('/').next().unwrap_or("").to_string();
        }

        let (pid, hides) = (p.pid, collapsed || p.collapsed);
        // the first ones again: processes that are each other's parent, where btop goes on until it crashes
        let places = match pid == self.root {
            true => 0..0,
            false => children(self.procs, pid),
        };
        let mut branch = TreeProc {
            at,
            children: Vec::with_capacity(places.len()),
        };
        for child in places {
            if collapsed && !filtering {
                self.procs[at].filtered = true;
            }
            let part = self.generate(child, depth + 1, hides, found);
            branch.children.push(part);

            let hidden = !filtering && hides;
            if !self.no_update && (hidden || self.aggregate) {
                let c = &mut self.procs[child];
                let (cpu_p, cpu_c, mem, threads) = (c.cpu_p, c.cpu_c, c.mem, c.threads);
                let alive = c.state != DEAD;
                if hidden {
                    c.filtered = true;
                    *self.filter_found += 1;
                }
                if alive {
                    let p = &mut self.procs[at];
                    p.cpu_p += cpu_p;
                    p.cpu_c += cpu_c;
                    p.mem = p.mem.wrapping_add(mem);
                    p.threads = p.threads.wrapping_add(threads);
                }
            }
        }
        branch
    }
}

/// btop's `tree_sort`: order the branches by the values that children add to, and number the rows. <hidden> is the row
/// of what the filter hides. btop's call for the children has one argument too few: they get as <hidden> whether their
/// parent hides them, and the filter alone decides
fn tree_sort(
    tree: &mut [TreeProc],
    procs: &mut [ProcInfo],
    (sorting, reverse): (&str, bool),
    row: &mut usize,
    hidden: usize,
) {
    let order = |a: &ProcInfo, b: &ProcInfo| match sorting {
        "threads" => b.threads.cmp(&a.threads),
        "memory" => b.mem.cmp(&a.mem),
        "cpu direct" => b.cpu_p.total_cmp(&a.cpu_p),
        "cpu lazy" => b.cpu_c.total_cmp(&a.cpu_c),
        _ => Ordering::Equal,
    };
    let unordered = sorting == "cpu direct" && tree.iter().any(|t| procs[t.at].cpu_p.is_nan());
    if !unordered {
        tree.sort_by(|a, b| {
            let (a, b) = (&procs[a.at], &procs[b.at]);
            if reverse { order(b, a) } else { order(a, b) }
        });
    }

    for branch in tree {
        let p = &mut procs[branch.at];
        p.tree_index = if p.filtered {
            hidden
        } else {
            *row += 1;
            *row - 1
        };
        let hides = p.collapsed || p.tree_index == hidden;
        let order = (sorting, reverse);
        tree_sort(&mut branch.children, procs, order, row, usize::from(hides));
    }
}

/// btop's `_collect_prefixes`; <header> is the lines of the parents
fn collect_prefixes(branch: &TreeProc, procs: &mut [ProcInfo], is_last: bool, header: &mut String) {
    let p = &mut procs[branch.at];
    let is_filtered = p.filtered;
    if is_filtered {
        p.depth = 0;
    }
    p.prefix.clear();
    p.prefix.push_str(header);
    p.prefix
        .push_str(match (branch.children.is_empty(), p.collapsed) {
            (false, true) => "[+]─",
            (false, false) => "[-]─",
            _ if is_last => " └─",
            _ => " ├─",
        });

    let Some(last) = branch.children.len().checked_sub(1) else {
        return;
    };
    let length = header.len();
    let mut none = String::new();
    let header = if is_filtered {
        &mut none
    } else {
        header.push_str(if is_last { "   " } else { " │ " });
        header
    };
    for (at, child) in branch.children.iter().enumerate() {
        collect_prefixes(child, procs, at == last, header);
    }
    header.truncate(length);
}

/// Collapse every parent, or expand all when every one is. Roots, whose parent is not in the list, stay as they are
fn toggle_tree_collapse(procs: &mut [ProcInfo]) {
    let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
    let parents: HashSet<u32> = procs.iter().map(|p| p.ppid).collect();
    let collapse = procs
        .iter()
        .any(|p| parents.contains(&p.pid) && pids.contains(&p.ppid) && !p.collapsed);
    for p in procs.iter_mut().filter(|p| pids.contains(&p.ppid)) {
        p.collapsed = collapse;
    }
}

/// Collapse the parents with many children, except the roots and their children. <procs> is sorted by parent
fn auto_collapse_oversized(procs: &mut [ProcInfo], threshold: i32) {
    let Some(root) = procs.first().map(|p| p.ppid) else {
        return;
    };
    if threshold <= 0 {
        return;
    }
    let roots: HashSet<u32> = procs[children(procs, root)].iter().map(|p| p.pid).collect();
    for at in 0..procs.len() {
        let p = &procs[at];
        if p.ppid != root
            && !roots.contains(&p.ppid)
            && children(procs, p.pid).len() >= threshold as usize
        {
            procs[at].collapsed = true;
        }
    }
}

/// On other systems: no processes
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
#[derive(Default)]
pub struct ProcCollector {
    pub list: ProcList,
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl ProcCollector {
    pub fn collect(&mut self, _cfg: &Config, _no_update: bool, _width: i32, _total_mem: u64) {}
}

#[cfg(test)]
pub mod tests {
    //! Every row of tests/golden/proc.tsv is what btop v1.4.8's own code made of these processes
    //! (tools/golden/proc_probe.cpp). The sorter's rows are here, the collector's in macos_proc.rs.
    use super::*;

    pub fn num<T: std::str::FromStr>(text: &str) -> T {
        text.parse()
            .unwrap_or_else(|_| panic!("not a number: {text}"))
    }

    pub fn equal(what: &str, btop: &str, rtop: &str) -> Result<(), String> {
        let differ = || format!("{what}\n  btop {btop}\n  rtop {rtop}");
        (btop == rtop).then_some(()).ok_or_else(differ)
    }

    #[test]
    fn places_sort_as_the_library_does() {
        let mut seed = 88_172_645_463_325_252_u64;
        let mut random = |below: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % below
        };
        for count in [0, 1, 2, 3, 20, 21, 50, 300, 2000] {
            for keys in [1, 2, 7, 1 << 40] {
                let process = |pid| ProcInfo {
                    pid,
                    mem: random(keys),
                    ..Default::default()
                };
                let mut ours: Vec<_> = (0..count).map(process).collect();
                let mut theirs = ours.clone();
                for _ in 0..2 {
                    sort_places(&mut ours, |a, b| b.mem.cmp(&a.mem));
                    theirs.sort_by_key(|p| std::cmp::Reverse(p.mem));
                    let pids = |list: &[ProcInfo]| list.iter().map(|p| p.pid).collect::<Vec<_>>();
                    assert_eq!(pids(&ours), pids(&theirs), "{count} processes, {keys} keys");
                    // nearly sorted, as from one update to the next
                    for list in [&mut ours, &mut theirs] {
                        if let Some(p) = list.get_mut(count as usize / 2) {
                            p.mem += 3;
                        }
                    }
                }
            }
        }
    }

    /// Processes that are each other's parent, or their own: btop's tree goes on until it crashes
    #[test]
    fn a_tree_without_a_root_ends() {
        for (parents, order) in [
            (&[(0, 0), (1, 0), (2, 1)][..], [0, 1, 2]),
            (&[(2, 4), (3, 2), (4, 3)], [3, 4, 2]),
        ] {
            let process = |&(pid, ppid)| ProcInfo {
                pid,
                ppid,
                ..Default::default()
            };
            let mut list = ProcList {
                procs: parents.iter().map(process).collect(),
                ..Default::default()
            };
            list.arrange_tree(
                &Config::new(),
                Changes {
                    sorted: false,
                    tree_mode: false,
                    filter: false,
                },
                false,
                false,
                |_| true,
            );
            let pids: Vec<u32> = list.procs.iter().map(|p| p.pid).collect();
            assert_eq!(pids, order);
        }
    }

    /// Whom a filter takes too long for is not shown. The others are, at every update
    #[test]
    fn a_slow_process_hides_no_other() {
        let grammar = Grammar::Linux { is_signed: false };
        let process = |(pid, name): (u32, String)| ProcInfo {
            pid,
            name,
            ..Default::default()
        };
        let mut list = ProcList {
            procs: [(1, "a".repeat(40)), (2, "ab".into()), (3, "c".into())]
                .map(process)
                .into(),
            filter: Filter::new(&format!("!a{}b", "+".repeat(24)), grammar),
            grammar,
            ..Default::default()
        };
        let changes = Changes {
            sorted: false,
            tree_mode: false,
            filter: true,
        };
        for update in 1..=20 {
            list.arrange(&Config::new(), changes, false, |_| true);
            let shown = list.procs.iter().filter(|p| !p.filtered).map(|p| p.pid);
            assert_eq!(shown.collect::<Vec<_>>(), [2], "update {update}");
            assert_eq!(list.numpids(), 1);
        }
    }

    /// A process as the probes print it, its texts through <text>
    pub fn show(p: &ProcInfo, text: impl Fn(&str) -> String) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{:x}:{:x}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}{}",
            p.pid,
            text(&p.name),
            text(&p.cmd),
            p.threads,
            text(&p.user),
            p.mem,
            nan_bits(p.cpu_p),
            nan_bits(p.cpu_c),
            p.state,
            p.p_nice,
            p.ppid,
            p.cpu_s,
            p.cpu_t,
            p.death_time,
            text(&p.short_cmd),
            p.prefix,
            p.depth,
            p.tree_index,
            u8::from(p.collapsed),
            u8::from(p.filtered)
        )
    }

    /// The count, the selection and the detail view
    pub fn show_details(list: &ProcList, cfg: &Config, text: impl Fn(&str) -> String) -> String {
        let d = &list.detailed;
        let join = |values: &VecDeque<i64>| {
            let texts: Vec<String> = values.iter().map(i64::to_string).collect();
            texts.join(" ")
        };
        format!(
            "{}/{}/{}/{}/{}/{}/{:x}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}",
            list.numpids(),
            cfg.get_i("proc_start"),
            cfg.get_i("proc_selected"),
            u8::from(list.redraw),
            d.last_pid,
            d.entry.pid,
            nan_bits(d.entry.cpu_p),
            d.entry.mem,
            d.elapsed,
            text(&d.parent),
            d.status,
            d.io_read,
            d.io_write,
            d.memory,
            d.first_mem,
            join(&d.cpu_percent),
            join(&d.mem_bytes)
        )
    }

    pub const MACOS_ROWS: &str = include_str!("../../tests/golden/proc.tsv");
    pub const LINUX_ROWS: &str = include_str!("../../tests/golden/proc_linux.tsv");
    /// The machine of `LINUX_ROWS` is an ARM one
    pub const LINUX: Grammar = Grammar::Linux { is_signed: false };
    const BOTH: [(Grammar, &str); 2] = [(Grammar::Macos, MACOS_ROWS), (LINUX, LINUX_ROWS)];

    /// Check every row whose name <replay> knows, which gives None for the others; returns how many it knew. Where btop
    /// crashed or took too long ("?") rtop only has to come back
    pub fn golden(
        file: &str,
        replay: impl Fn(&[&str], &str) -> Option<Result<(), String>>,
    ) -> usize {
        let (mut rows, mut wrong) = (0, Vec::new());
        for line in file.lines() {
            let (call, expected) = line.rsplit_once('\t').unwrap();
            let Some(result) = replay(&call.split('\t').collect::<Vec<_>>(), expected) else {
                continue;
            };
            if expected == "?" {
                continue;
            }
            rows += 1;
            wrong.extend(result.err());
        }
        assert!(
            wrong.is_empty(),
            "{} of {rows} differ:\n{}",
            wrong.len(),
            wrong[..wrong.len().min(6)].join("\n")
        );
        rows
    }

    /// The bits of <value>. 0 / 0 has a sign on Intel's processors and none on ARM's, where the rows were recorded
    fn nan_bits(value: f64) -> u64 {
        if value.is_nan() {
            f64::NAN.to_bits()
        } else {
            value.to_bits()
        }
    }

    fn bits(hex: &str) -> f64 {
        f64::from_bits(u64::from_str_radix(hex, 16).unwrap())
    }

    /// cpu_t is the place in the list before the sort
    fn process(at: usize, row: &str) -> ProcInfo {
        let f: Vec<&str> = row.split(':').collect();
        ProcInfo {
            pid: f[0].parse().unwrap(),
            name: f[1].into(),
            cmd: f[2].into(),
            threads: f[3].parse().unwrap(),
            user: f[4].into(),
            mem: f[5].parse().unwrap(),
            cpu_p: bits(f[6]),
            cpu_c: bits(f[7]),
            cpu_t: at as u64,
            ..Default::default()
        }
    }

    #[test]
    fn sorts_as_btop() {
        let rows = golden(MACOS_ROWS, |row, expected| {
            let ["sort", keys, list] = row else {
                return None;
            };
            let list: Vec<ProcInfo> = list
                .split(';')
                .filter(|p| !p.is_empty())
                .enumerate()
                .map(|(at, p)| process(at, p))
                .collect();
            let calls = keys.split(';').flat_map(|key| [(key, false), (key, true)]);
            let orders: Vec<&str> = expected.split(';').collect();
            assert_eq!(calls.clone().count(), orders.len());
            for ((key, reverse), order) in calls.zip(orders) {
                let mut procs = list.clone();
                proc_sorter(&mut procs, key, reverse, false);
                let got: Vec<_> = procs.iter().map(|p| p.cpu_t.to_string()).collect();
                if got.join(" ") != order {
                    let got = got.join(" ");
                    return Some(Err(format!(
                        "{key:?} reverse {reverse}\n  btop {order}\n  rtop {got}"
                    )));
                }
            }
            Some(Ok(()))
        });
        assert!(rows > 100, "only {rows} golden rows");
    }

    /// A process that starts in the microsecond of an update has used 0 in 0: btop's order is then up to its compiler,
    /// but rtop must not stop
    #[test]
    fn sorts_a_nan() {
        for at in 0..200 {
            let mut procs: Vec<ProcInfo> = (0..200u32)
                .map(|i| ProcInfo {
                    cpu_c: f64::from(i * 7919 % 200),
                    ..Default::default()
                })
                .collect();
            procs[at].cpu_c = f64::NAN;
            for reverse in [false, true] {
                proc_sorter(&mut procs, "cpu lazy", reverse, false);
            }
        }
    }

    /// A text written as the hex numbers of its bytes
    fn text(hex: &str) -> String {
        let byte = |at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(byte).collect();
        crate::tools::from_bytes(&bytes)
    }

    /// Each expression on every text: search and match, 0 no, 1 yes, 2 too complex; nothing when it is not valid
    #[test]
    fn regexes_as_cpp() {
        for (grammar, file) in BOTH {
            let texts = std::cell::OnceCell::new();
            let rows = golden(file, |row, expected| {
                let pattern = match row {
                    ["texts", some] => {
                        texts
                            .set(some.split(',').map(text).collect::<Vec<_>>())
                            .unwrap();
                        return None;
                    }
                    ["regex", pattern] => text(pattern),
                    _ => return None,
                };
                let digit = |answer: Result<bool, TooComplex>| match answer {
                    Ok(is_match) => char::from(b'0' + u8::from(is_match)),
                    Err(TooComplex) => '2',
                };
                let regex = Regex::new(&pattern, grammar);
                let got: String = regex.iter().fold(String::new(), |mut got, regex| {
                    for text in texts.get().unwrap() {
                        got.extend([digit(regex.search(text)), digit(regex.matches(text))]);
                    }
                    got
                });
                let differ = || format!("{grammar:?} {pattern:?}: btop {expected} rtop {got}");
                Some((got == expected).then_some(()).ok_or_else(differ))
            });
            assert!(rows > 6000, "only {rows} golden rows of {grammar:?}");
        }
    }

    #[test]
    fn filters_as_btop() {
        for (grammar, file) in BOTH {
            let rows = golden(file, |row, expected| {
                let ["filter", filter, some] = row else {
                    return None;
                };
                let filter = Filter::new(&text(filter), grammar);
                let answer = |row: &str| {
                    let f: Vec<&str> = row.split(':').collect();
                    let p = ProcInfo {
                        pid: f[0].parse().unwrap(),
                        name: text(f[1]),
                        cmd: text(f[2]),
                        user: text(f[3]).into(),
                        ..Default::default()
                    };
                    if filter.matches(&p) { '1' } else { '0' }
                };
                let got: String = some.split(';').map(answer).collect();
                let differ =
                    || format!("{grammar:?} {:?}: btop {expected} rtop {got}", filter.text);
                Some((got == expected).then_some(()).ok_or_else(differ))
            });
            assert!(rows > 800, "only {rows} golden rows of {grammar:?}");

            // the characters with a name, as in [[.hyphen.]]: which bytes match
            let rows = golden(file, |row, expected| {
                let ["named", name] = row else {
                    return None;
                };
                let filter = Filter::new(&format!("!^[[{}]]$", text(name)), grammar);
                let is_match = |byte: &u8| {
                    filter.matches(&ProcInfo {
                        pid: 10,
                        cmd: crate::tools::from_bytes(&[*byte]),
                        ..Default::default()
                    })
                };
                let got = (1..=255).filter(is_match).map(|b| format!("{b:02x}"));
                let got = got.collect::<String>();
                let differ =
                    || format!("{grammar:?} {:?}: btop {expected} rtop {got}", filter.text);
                Some((got == expected).then_some(()).ok_or_else(differ))
            });
            assert!(rows > 180, "only {rows} golden rows of {grammar:?}");
        }
    }
}
