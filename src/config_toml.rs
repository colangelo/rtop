// rtop's own (not ported). Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

//! rtop.toml: the settings that differ from the defaults, in the sections of the options menu. `toml` reads and edits the
//! text; here the settings get their names and values.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use super::{Config, DEFAULT_BOOLS, DEFAULT_INTS, DESCRIPTIONS, OWN_STRINGS, Plat, create_file};
use super::{VALID_GRAPH_SYMBOLS_DEF, replace_file};
use crate::config_options::{CATEGORIES, Choices, OWN_OPTIONS, OptionDef};
use crate::shared::Shared;
use crate::toml::{self, Item, Line, Value};
use crate::tools::{Term, ssplit};

const FIRST_LINE: &str =
    "# rtop's settings: only what differs from the defaults. All of them: rtop --default-config";

/// btop's name of the menu's category and of the box, and our section
const SECTIONS: [(&str, &str); 6] = [
    ("general", "general"),
    ("cpu", "cpu"),
    ("gpu", "gpu"),
    ("mem", "memory"),
    ("net", "network"),
    ("proc", "processes"),
];
/// These hold several words with spaces between them in btop's format, and are lists here
const LISTS: [&str; 5] = [
    "shown_boxes",
    "shown_gpus",
    "cpu_core_map",
    "io_graph_speeds",
    "disks_filter",
];
const BOXES: [&str; 10] = [
    "cpu", "mem", "net", "proc", "gpu0", "gpu1", "gpu2", "gpu3", "gpu4", "gpu5",
];
const MAX_PRESETS: usize = 9;

pub struct Name {
    pub btop: &'static str,
    pub section: &'static str,
    pub name: &'static str,
    /// In this build
    pub here: bool,
}

/// Every setting that a file holds, in the order of the menu
pub static NAMES: LazyLock<Vec<Name>> = LazyLock::new(|| {
    let mut names = Vec::new();
    for category in CATEGORIES {
        let section = SECTIONS.iter().find(|s| s.0 == category.name);
        let section = section.map_or("general", |s| s.1);
        let mut add = |btop: &'static str, plat: Plat| {
            names.push(Name {
                btop,
                section,
                name: short(category.name, btop),
                here: plat.enabled(),
            });
        };
        for option in category.options {
            add(option.name, option.plat);
            if option.name == "theme_background" {
                OWN_OPTIONS.iter().for_each(|own| add(own.name, own.plat));
            }
        }
        if category.name == "proc" {
            // the one setting that btop's menu leaves out
            add("proc_info_smaps", Plat::All);
        }
    }
    names
});

/// Without what only repeats the section
fn short(category: &str, btop: &'static str) -> &'static str {
    if btop.strip_prefix("graph_symbol_") == Some(category) {
        return "graph_symbol";
    }
    btop.strip_prefix(category)
        .and_then(|rest| rest.strip_prefix('_'))
        .unwrap_or(btop)
}

fn find(section: Option<&str>, key: &str) -> Option<&'static Name> {
    let ours = |n: &&Name| Some(n.section) == section && n.name == key;
    let names = || NAMES.iter();
    names()
        .find(ours)
        .or_else(|| names().find(|n| n.btop == key))
}

fn by_btop(name: &str) -> &'static Name {
    let found = NAMES.iter().find(|n| n.btop == name);
    found.expect("every setting of a file has a name")
}

/// A mistake in the file
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub line: usize,
    pub text: String,
}

/// Where the settings stand while the file is read
#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// Above the first section: btop's names count
    Top,
    Section(&'static str),
    /// `[presets]` itself
    Presets,
    Preset(usize),
    /// Passed over: its first line is reported already
    Lost,
}

/// A `[presets.NAME]`
struct Table {
    name: String,
    head: usize,
    /// The line of each key that is there, and the last line of all
    keys: [Option<usize>; 3],
    last: usize,
    lists: [Vec<String>; 3],
    wrong: bool,
}
const PRESET_KEYS: [&str; 3] = ["boxes", "moved", "graph_symbols"];

impl Table {
    /// The preset in btop's format, or what is wrong
    fn preset(&self) -> Result<String, String> {
        let [boxes, moved, symbols] = &self.lists;
        if boxes.is_empty() {
            return Err("needs boxes".into());
        }
        if boxes.len() > 4 {
            return Err("more than 4 boxes".into());
        }
        for (i, name) in boxes.iter().enumerate() {
            if !BOXES.contains(&name.as_str()) {
                return Err(format!("no box is called \"{name}\""));
            }
            if boxes[..i].contains(name) {
                return Err(format!("the box \"{name}\" stands twice"));
            }
        }
        if let Some(other) = moved.iter().find(|m| !boxes.contains(m)) {
            return Err(format!("moved: \"{other}\" is not in boxes"));
        }
        let mut chosen = HashMap::new();
        for entry in symbols {
            let (name, symbol) = entry.split_once(':').unwrap_or((entry, ""));
            if !boxes.iter().any(|b| b == name) || !VALID_GRAPH_SYMBOLS_DEF.contains(&symbol) {
                let kinds = VALID_GRAPH_SYMBOLS_DEF.join(", ");
                return Err(format!(
                    "graph_symbols: \"{entry}\" is no box of it with one of {kinds}, as in \"cpu:block\""
                ));
            }
            chosen.insert(name, symbol);
        }
        let entry = |name: &String| {
            let symbol = chosen.get(name.as_str()).copied().unwrap_or("default");
            format!("{name}:{}:{symbol}", u8::from(moved.contains(name)))
        };
        Ok(boxes.iter().map(entry).collect::<Vec<_>>().join(","))
    }
}

/// The lists of a preset in btop's format, if they say all of it
fn lists_of(preset: &str) -> Option<[Vec<String>; 3]> {
    let mut lists = [Vec::new(), Vec::new(), Vec::new()];
    for entry in preset.split(',') {
        let mut parts = entry.split(':');
        let (name, position, symbol) = (parts.next()?, parts.next()?, parts.next()?);
        lists[0].push(name.to_string());
        if position == "1" {
            lists[1].push(name.to_string());
        }
        if symbol != "default" {
            lists[2].push(format!("{name}:{symbol}"));
        }
    }
    let table = Table {
        name: String::new(),
        head: 0,
        keys: [None; 3],
        last: 0,
        lists,
        wrong: false,
    };
    (table.preset().as_deref() == Ok(preset)).then_some(table.lists)
}

/// What a text says
pub struct Read {
    lines: Vec<Line>,
    /// The section that each line of <lines> stands in
    places: Vec<Place>,
    /// Every setting in btop's format, the defaults included
    pub values: HashMap<&'static str, String>,
    /// The line of each setting that counts, else the first one that is wrong
    counts: HashMap<&'static str, usize>,
    tables: Vec<Table>,
    /// Those of <tables> that count, in order
    good_tables: Vec<usize>,
    /// `presets` in [general] counts, not the tables
    one_line: bool,
    pub reports: Vec<Report>,
}

pub fn read(text: &[u8]) -> Read {
    let mut r = Read {
        lines: toml::read(text),
        places: Vec::new(),
        values: HashMap::new(),
        counts: HashMap::new(),
        tables: Vec::new(),
        good_tables: Vec::new(),
        one_line: false,
        reports: Vec::new(),
    };
    let mut checker = Checker::new();
    let mut place = Place::Top;
    let mut right: HashMap<&str, usize> = HashMap::new();
    let lines = std::mem::take(&mut r.lines);
    for (i, line) in lines.iter().enumerate() {
        let mut report = |text: String| {
            r.reports.push(Report {
                line: line.number,
                text,
            });
        };
        let (key, value) = match &line.item {
            Item::Section(path) => {
                let path: Vec<&str> = path.iter().map(String::as_str).collect();
                let ours = |name: &str| SECTIONS.iter().find(|s| s.1 == name);
                place = match path[..] {
                    ["presets"] => Place::Presets,
                    ["presets", name] if r.tables.iter().any(|t| t.name == name) => {
                        report(format!(
                            "a second preset called \"{name}\"; the first counts"
                        ));
                        Place::Lost
                    }
                    ["presets", name] => {
                        r.tables.push(Table {
                            name: name.to_string(),
                            head: i,
                            keys: [None; 3],
                            last: i,
                            lists: Default::default(),
                            wrong: false,
                        });
                        Place::Preset(r.tables.len() - 1)
                    }
                    [name] if ours(name).is_some() => {
                        Place::Section(ours(name).map_or("", |s| s.1))
                    }
                    _ => {
                        let known = SECTIONS.map(|s| s.1).join(", ");
                        report(format!(
                            "no section is called [{}]: there are {known} and presets.NAME",
                            path.join(".")
                        ));
                        Place::Lost
                    }
                };
                r.places.push(place);
                continue;
            }
            Item::Bad {
                section: true, why, ..
            } => {
                report(format!(
                    "{why}; what follows is passed over, to the next section"
                ));
                place = Place::Lost;
                r.places.push(place);
                continue;
            }
            Item::Bad { key: None, why, .. } => {
                if place != Place::Lost {
                    report(why.clone());
                }
                r.places.push(place);
                continue;
            }
            Item::Bad {
                key: Some(key),
                why,
                ..
            } => (key, Err(why.clone())),
            Item::Setting { key, value, .. } => (key, Ok(value)),
        };
        r.places.push(place);
        let section = match place {
            Place::Lost => continue,
            Place::Preset(n) => {
                let table = &mut r.tables[n];
                table.last = i;
                let Some(k) = PRESET_KEYS.iter().position(|k| k == key) else {
                    let known = PRESET_KEYS.join(", ");
                    report(format!("a preset has no {key}, only {known}"));
                    continue;
                };
                if table.keys[k].is_some() {
                    report(format!(
                        "{key} stands twice in this preset; the first counts"
                    ));
                    continue;
                }
                table.keys[k] = Some(i);
                match value {
                    Ok(Value::List(items)) => table.lists[k].clone_from(items),
                    Ok(_) => {
                        report(format!(
                            "{key}: a list is needed, as in [\"cpu\", \"proc\"]"
                        ));
                        table.wrong = true;
                    }
                    Err(why) => {
                        report(format!("{key}: {why}"));
                        table.wrong = true;
                    }
                }
                continue;
            }
            Place::Section(section) => Some(section),
            Place::Top | Place::Presets => None,
        };
        let Some(name) = find(section, key) else {
            let place = section.map_or_else(String::new, |s| format!(" in [{s}]"));
            report(format!("there is no setting {key}{place}"));
            continue;
        };
        // a setting of the other system: one file may serve both
        if !name.here {
            continue;
        }
        let known = name.name;
        if let Some(first) = right.get(name.btop) {
            report(format!(
                "{known} stands in line {first} already, which counts"
            ));
            continue;
        }
        let value = value
            .and_then(|v| in_btops_format(name.btop, v))
            .and_then(|v| checker.check(name.btop, &v).map(|()| v));
        match value {
            Ok(value) => {
                r.values.insert(name.btop, value);
                right.insert(name.btop, line.number);
                r.counts.insert(name.btop, i);
            }
            Err(why) => {
                report(format!("{known}: {why}"));
                r.counts.entry(name.btop).or_insert(i);
            }
        }
    }
    r.lines = lines;
    r.one_line = right.contains_key("presets");
    r.read_presets();
    let defaults = Config::new();
    for name in NAMES.iter().filter(|n| n.here) {
        let default = || defaults.get_as_string(name.btop);
        r.values.entry(name.btop).or_insert_with(default);
    }
    r.reports.sort_by_key(|report| report.line);
    r
}

impl Read {
    fn read_presets(&mut self) {
        let mut presets = Vec::new();
        for (i, table) in self.tables.iter().enumerate() {
            let mut report = |text: String| {
                self.reports.push(Report {
                    line: self.lines[table.head].number,
                    text: format!("preset \"{}\": {text}", table.name),
                });
            };
            if self.one_line {
                report("presets in [general] counts instead".into());
            } else if !table.wrong {
                match table.preset() {
                    Ok(_) if presets.len() == MAX_PRESETS => {
                        report(format!("the keys reach {MAX_PRESETS} presets, not more"));
                    }
                    Ok(preset) => {
                        presets.push(preset);
                        self.good_tables.push(i);
                    }
                    Err(why) => report(why),
                }
            }
        }
        if !presets.is_empty() {
            self.values.insert("presets", presets.join(" "));
        }
    }
}

/// The value as btop's format has it, or why it cannot be one
fn in_btops_format(name: &str, value: &Value) -> Result<String, String> {
    let is_list = LISTS.contains(&name) || name == "presets";
    let needed = if DEFAULT_BOOLS.iter().any(|e| e.0 == name) {
        "true or false"
    } else if DEFAULT_INTS.iter().any(|e| e.0 == name) {
        "a whole number without quotes"
    } else if is_list {
        "a list of texts"
    } else {
        "a text in quotes"
    };
    match value {
        Value::Bool(value) if needed.starts_with("true") => {
            Ok(if *value { "True" } else { "False" }.to_string())
        }
        Value::Number(number) if needed.contains("number") => Ok(number.to_string()),
        Value::Text(text) if is_list || needed.contains("quotes") && !needed.contains("number") => {
            Ok(text.clone())
        }
        Value::List(items) if name == "presets" && !items.is_empty() => Err(
            "a preset is a table, [presets.NAME]; only an empty list, for none, stands here".into(),
        ),
        Value::List(items) if is_list => {
            match items.iter().find(|i| i.is_empty() || i.contains(' ')) {
                Some(item) => Err(format!("\"{item}\" is empty or has a space in it")),
                None => Ok(items.join(" ")),
            }
        }
        _ => Err(format!("{needed} is needed")),
    }
}

/// The reverse: a list where that says the same
fn in_our_format(name: &str, value: &str) -> Value {
    if DEFAULT_BOOLS.iter().any(|e| e.0 == name) {
        return Value::Bool(value == "True");
    }
    if DEFAULT_INTS.iter().any(|e| e.0 == name) {
        return Value::Number(value.parse().unwrap_or_default());
    }
    let words = ssplit(value, ' ');
    let is_list = LISTS.contains(&name) || (name == "presets" && value.is_empty());
    if is_list && words.join(" ") == value {
        return Value::List(words);
    }
    Value::Text(value.to_string())
}

fn option(name: &str) -> Option<&'static OptionDef> {
    let btops = CATEGORIES.iter().flat_map(|c| c.options);
    btops.chain(OWN_OPTIONS).find(|o| o.name == name)
}

/// btop's checks of a value, and those that its config file lacks
struct Checker {
    config: Config,
    term: Term,
    shared: Shared,
}

impl Checker {
    fn new() -> Self {
        let mut config = Config::new();
        // sizes and gpus are looked at later, as in btop
        config.init_conf = true;
        Self {
            config,
            term: Term::new(),
            shared: Shared::default(),
        }
    }

    fn check(&mut self, name: &str, value: &str) -> Result<(), String> {
        let c = &mut self.config;
        if DEFAULT_BOOLS.iter().any(|e| e.0 == name) {
            return Ok(());
        }
        if DEFAULT_INTS.iter().any(|e| e.0 == name) {
            if value.starts_with('-') {
                return Err("a number below 0".into());
            }
            return match c.int_valid(name, value) {
                true => Ok(()),
                false => Err(c.valid_error.clone()),
            };
        }
        if let Some(Choices::List(list)) = option(name).map(OptionDef::choices)
            && name != "version_color"
            && !list.contains(&value)
        {
            return Err(format!("\"{value}\" is none of {}", list.join(", ")));
        }
        if name == "shown_boxes"
            && let Some(other) = ssplit(value, ' ')
                .iter()
                .find(|b| !BOXES.contains(&b.as_str()))
        {
            return Err(format!("no box is called \"{other}\""));
        }
        match c.string_valid(name, value, &self.term, &self.shared) {
            true => Ok(()),
            false => Err(c.valid_error.clone()),
        }
    }
}

/// <text> with setting <name> at <value>, a value of btop's format
fn with(text: &[u8], name: &'static str, value: &str) -> Vec<u8> {
    let r = read(text);
    if r.values[name] == value {
        return text.to_vec();
    }
    if name == "presets" {
        return r.with_presets(text, value);
    }
    let new = in_our_format(name, value);
    if let Some(&line) = r.counts.get(name) {
        return toml::replaced(text, toml::new_value(text, &r.lines[line], &new));
    }
    r.with_line(text, by_btop(name), &new)
}

impl Read {
    /// A new line: after the last setting of its section, or in a new section at the end
    fn with_line(&self, text: &[u8], name: &Name, value: &Value) -> Vec<u8> {
        let line = [name.name.as_bytes(), b" = ", &toml::written(value)].concat();
        let ours = |p: &Place| *p == Place::Section(name.section);
        let Some(first) = self.places.iter().position(ours) else {
            let head = format!("[{}]", name.section).into_bytes();
            return with_section(text, vec![head, line]);
        };
        let more = self.places[first..]
            .iter()
            .skip(1)
            .zip(&self.lines[first + 1..]);
        let more = more
            .take_while(|(p, l)| ours(p) && !matches!(l.item, Item::Section(_)))
            .count();
        let at = self.lines[first + more].span.end;
        toml::replaced(text, vec![toml::new_lines(text, at, &[line])])
    }

    fn with_presets(&self, text: &[u8], value: &str) -> Vec<u8> {
        let presets = ssplit(value, ' ');
        let lists: Option<Vec<_>> = presets.iter().map(|p| lists_of(p)).collect();
        let lists = lists.filter(|l| l.len() <= MAX_PRESETS && presets.join(" ") == value);
        let line = self.counts.get("presets").map(|&i| &self.lines[i]);
        // a line that counts stays one if it is a text, or if there are tables that would count without it; a line that is
        // wrong takes the value if nothing else has it
        let is_text = matches!(
            line.map(|l| &l.item),
            Some(Item::Setting {
                value: Value::Text(_),
                ..
            })
        );
        let takes = match line {
            Some(_) if self.one_line => is_text || !self.tables.is_empty(),
            Some(_) => self.good_tables.is_empty(),
            None => false,
        };
        let mut edits = Vec::new();
        let lists = match lists {
            Some(lists) if !lists.is_empty() && !takes => lists,
            // one line: none at all, a line that is there already, or what tables cannot say
            _ => {
                for &t in &self.good_tables {
                    edits.extend(self.without(&self.tables[t]));
                }
                let new = in_our_format("presets", value);
                let Some(line) = line else {
                    let text = toml::replaced(text, edits);
                    return read(&text).with_line(&text, by_btop("presets"), &new);
                };
                edits.extend(toml::new_value(text, line, &new));
                return toml::replaced(text, edits);
            }
        };
        if let Some(line) = line.filter(|_| self.one_line) {
            edits.push((line.span.clone(), Vec::new()));
        }
        let old = &self.good_tables;
        for (&t, new) in old.iter().zip(&lists) {
            self.change_table(text, &self.tables[t], new, &mut edits);
        }
        for &t in old.iter().skip(lists.len()) {
            edits.extend(self.without(&self.tables[t]));
        }
        let mut number = 0;
        let mut new_tables = Vec::new();
        for new in lists.iter().skip(old.len()) {
            let name = loop {
                number += 1;
                let name = number.to_string();
                if number > old.len() && self.tables.iter().all(|t| t.name != name) {
                    break name;
                }
            };
            let head = [b"[presets.", toml::written_name(&name).as_slice(), b"]"].concat();
            let keys = PRESET_KEYS.iter().zip(new).filter(|(_, l)| !l.is_empty());
            let keys = keys.map(|(k, l)| preset_line(k, l));
            new_tables.push(std::iter::once(head).chain(keys).collect::<Vec<_>>());
        }
        // behind the last preset, else at the end
        let at = old
            .last()
            .map(|&t| self.lines[self.tables[t].last].span.end);
        match at {
            Some(at) if !new_tables.is_empty() => {
                let spaced = new_tables
                    .into_iter()
                    .flat_map(|t| [vec![Vec::new()], t].concat());
                edits.push(toml::new_lines(text, at, &spaced.collect::<Vec<_>>()));
                toml::replaced(text, edits)
            }
            _ => new_tables
                .into_iter()
                .fold(toml::replaced(text, edits), |text, t| {
                    with_section(&text, t)
                }),
        }
    }

    /// The edits that take a preset out. Comments and lines that are not its own stay
    fn without(&self, table: &Table) -> Vec<(std::ops::Range<usize>, Vec<u8>)> {
        let own = table.keys.iter().flatten().chain([&table.head]);
        own.map(|&i| (self.lines[i].span.clone(), Vec::new()))
            .collect()
    }

    fn change_table(
        &self,
        text: &[u8],
        table: &Table,
        new: &[Vec<String>; 3],
        edits: &mut Vec<(std::ops::Range<usize>, Vec<u8>)>,
    ) {
        let same = |k: usize| match k {
            // an entry that says "default" says nothing
            2 => {
                let telling = table.lists[2].iter().filter(|s| !s.ends_with(":default"));
                telling.eq(&new[2]) || same_set(&table.lists[2], &new[2])
            }
            1 => same_set(&table.lists[1], &new[1]),
            _ => table.lists[k] == new[k],
        };
        let mut added = Vec::new();
        for (k, key) in PRESET_KEYS.iter().enumerate().filter(|(k, _)| !same(*k)) {
            match table.keys[k] {
                Some(i) => {
                    let list = Value::List(new[k].clone());
                    edits.extend(toml::new_value(text, &self.lines[i], &list));
                }
                None => added.push(preset_line(key, &new[k])),
            }
        }
        if !added.is_empty() {
            let own = table.keys.iter().flatten().max().unwrap_or(&table.head);
            edits.push(toml::new_lines(text, self.lines[*own].span.end, &added));
        }
    }
}

/// The order of moved and graph_symbols says nothing
fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|x| b.contains(x))
}

fn preset_line(key: &str, list: &[String]) -> Vec<u8> {
    let list = toml::written(&Value::List(list.to_vec()));
    [key.as_bytes(), b" = ", &list].concat()
}

/// <text> with a section at its end, after an empty line
fn with_section(text: &[u8], mut section: Vec<Vec<u8>>) -> Vec<u8> {
    if !text.is_empty() {
        section.insert(0, Vec::new());
    }
    toml::replaced(text, vec![toml::new_lines(text, text.len(), &section)])
}

/// What a `Config` keeps of its rtop.toml
#[derive(Clone, Debug, Default)]
pub struct Kept {
    /// Every setting after the last reading. What differs from it now was changed since
    pub values: HashMap<&'static str, String>,
    /// The text while there is no file yet
    pub fresh: Vec<u8>,
    /// The file is there and could not be read: never write over it
    pub unreadable: bool,
}

fn named(reports: Vec<Report>, path: &Path) -> impl Iterator<Item = String> {
    let file = path.file_name().unwrap_or(path.as_os_str());
    let file = file.to_string_lossy().into_owned();
    reports
        .into_iter()
        .map(move |r| format!("{file} line {}: {}", r.line, r.text))
}

pub fn is_toml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "toml")
}

impl Config {
    /// Read rtop.toml. What it does not name gets its default
    pub(super) fn load_toml(&mut self, path: &Path, reports: &mut Vec<String>) {
        let mut kept = self.toml.take().unwrap_or_default();
        kept.unreadable = false;
        let text = match std::fs::read(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if kept.fresh.is_empty() {
                    kept.fresh = format!("{FIRST_LINE}\n").into_bytes();
                }
                kept.fresh.clone()
            }
            Err(e) => {
                reports.push(format!(
                    "{}: {e}. The defaults count, and nothing is saved",
                    path.display()
                ));
                kept.unreadable = true;
                Vec::new()
            }
        };
        let r = read(&text);
        reports.extend(named(r.reports, path));
        for (name, value) in &r.values {
            self.take(name, value);
        }
        kept.values = r.values;
        self.toml = Some(kept);
    }

    /// Set a value that was read and checked
    fn take(&mut self, name: &str, value: &str) {
        if let Some(b) = self.bools.get_mut(name) {
            *b = value == "True";
        } else if let Some(i) = self.ints.get_mut(name) {
            *i = value.parse().unwrap_or(*i);
        } else if let Some(s) = self.strings.get_mut(name) {
            *s = value.to_string();
        }
    }

    /// This value is not the user's: do not save it
    pub(super) fn not_changed(&mut self, name: &'static str) {
        let value = self.get_as_string(name);
        if let Some(kept) = &mut self.toml {
            kept.values.insert(name, value);
        }
    }

    /// Write what was changed since the file was read into its lines
    pub(super) fn save_toml(&mut self) -> Result<(), String> {
        let (Some(kept), Some(path)) = (&self.toml, &self.conf_file) else {
            return Ok(());
        };
        if kept.unreadable {
            return Ok(());
        }
        let failed = |e| format!("{}: not saved: {e}", path.display());
        let (old, there) = match std::fs::read(path) {
            Ok(text) => (text, true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (kept.fresh.clone(), false),
            Err(e) => return Err(failed(e)),
        };
        let (new, refused) = self.changed_text(&old, kept)?;
        if !there {
            create_file(path, &new).map_err(failed)?;
        } else if new != old {
            replace_file(path, &new).map_err(failed)?;
        }
        let answer = if refused.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{}: not saved: {}",
                path.display(),
                refused.join("; ")
            ))
        };
        let names = NAMES.iter().filter(|n| n.here);
        let now = names
            .map(|n| (n.btop, self.get_as_string(n.btop)))
            .collect();
        if let Some(kept) = &mut self.toml {
            kept.values = now;
        }
        answer
    }

    /// <old> with what was changed, and what was not taken because reading it back would call it a mistake
    fn changed_text(&self, old: &[u8], kept: &Kept) -> Result<(Vec<u8>, Vec<String>), String> {
        let mut expected = read(old).values;
        let (mut text, mut refused) = (old.to_vec(), Vec::new());
        let mut checker = Checker::new();
        for name in NAMES.iter().filter(|n| n.here) {
            let value = self.get_as_string(name.btop);
            if kept.values.get(name.btop) == Some(&value) {
                continue;
            }
            if let Err(why) = checker.check(name.btop, &value) {
                refused.push(format!("{}: {why}", name.name));
                continue;
            }
            text = with(&text, name.btop, &value);
            expected.insert(name.btop, value);
        }
        let got = read(&text).values;
        if got == expected {
            return Ok((text, refused));
        }
        let wrong: Vec<&str> = NAMES
            .iter()
            .filter(|n| got.get(n.btop) != expected.get(n.btop))
            .map(|n| n.name)
            .collect();
        Err(format!(
            "rtop.toml: not saved, because the file would then say something else for {}",
            wrong.join(", ")
        ))
    }

    /// The text of a new rtop.toml with the settings of this config
    fn as_toml(&self) -> Result<(Vec<u8>, Vec<String>), String> {
        let first = format!("{FIRST_LINE}\n").into_bytes();
        let kept = Kept {
            values: read(&first).values,
            ..Kept::default()
        };
        self.changed_text(&first, &kept)
    }

    /// Without -c: rtop.toml in <dir>. At the first start it is made from rtop.conf, else from btop.conf in <btop_dir>,
    /// which stay as they are
    pub fn use_toml(&mut self, dir: &Path, btop_dir: Option<&Path>, reports: &mut Vec<String>) {
        let path = dir.join("rtop.toml");
        self.conf_file = Some(path.clone());
        if path.exists() {
            return;
        }
        let btops = btop_dir.map(|dir| dir.join("btop.conf"));
        let old = [Some(dir.join("rtop.conf")), btops];
        let mut config = Config::new();
        if let Some(old) = old.iter().flatten().find(|p| p.is_file()) {
            let mut warnings = Vec::new();
            config.init_conf = true;
            let (term, shared) = (Term::new(), Shared::default());
            config.load(old, &mut warnings, &term, &shared);
            let shown = old.display();
            reports.extend(warnings.into_iter().map(|w| format!("{shown}: {w}")));
        }
        let fresh = match config.as_toml() {
            Ok((text, refused)) => {
                reports.extend(refused.into_iter().map(|r| format!("not taken over: {r}")));
                text
            }
            Err(why) => {
                reports.push(why);
                return;
            }
        };
        if let Err(e) = create_file(&path, &fresh) {
            reports.push(format!("{}: {e}", path.display()));
        }
        self.toml = Some(Kept {
            fresh,
            ..Kept::default()
        });
    }
}

/// What the descriptions of btop's config file say otherwise here
const OTHER_WORDS: [(&str, &str); 10] = [
    (
        "color_theme",
        "\"Default\", \"TTY\" or the name of a theme, as in \"nord\". All of btop's are built in. Your own .theme files go into\n~/.config/rtop/themes; those in ~/.config/btop/themes are found too.",
    ),
    (
        "shown_boxes",
        "The boxes that are shown: cpu, mem, net, proc and gpu0 to gpu5.",
    ),
    (
        "proc_sorting",
        "\"pid\", \"name\", \"command\", \"threads\", \"user\", \"memory\", \"cpu direct\" or \"cpu lazy\", which follows the cpu\nmore slowly and is easier to read.",
    ),
    (
        "base_10_bitrate",
        "\"True\" shows bitrates in base 10 (Kbps, Mbps), \"False\" in binary sizes (Kibps, Mibps), \"Auto\" as base_10_sizes says.",
    ),
    (
        "disable_presets",
        "Which presets the keys leave out: \"Off\" none, \"Default\" the one with all boxes, \"Custom\" your own, \"All\" all.",
    ),
    (
        "shown_gpus",
        "The makers whose gpus are shown: nvidia, amd, intel, apple.",
    ),
    (
        "cpu_core_map",
        "Which core gets the temperature of which, where the system has them wrong: \"x:y\" gives core x that of core y,\nas in [\"4:0\", \"5:1\"].",
    ),
    (
        "io_graph_speeds",
        "The top speed of a disk's io graph in MiB/s, 100 by default, as in [\"/mnt/media:100\", \"/:20\"].",
    ),
    (
        "disks_filter",
        "Only these mountpoints are shown, as in [\"/boot\", \"/home\"]. With \"exclude=\" before the first one, all others\nare: [\"exclude=/boot\", \"/home\"].",
    ),
    (
        "presets",
        "[] for no presets of your own. Others are tables, [presets.NAME], as at the end.",
    ),
];
const PRESETS_WORDS: &str = "# The keys p and P go through all boxes and then the presets, in this order, 9 at most. These three count while the file
# has none. moved: boxes in their other place, cpu at the bottom, mem below net, proc on the left. graph_symbols: default,
# braille, block or tty for a box.
";

/// `rtop --default-config`: every setting, commented out
pub fn default_text() -> String {
    let config = Config::new();
    let mut out = String::from(
        "# rtop's settings, each at its default. Without the # before its name a setting counts.\n",
    );
    for (_, section) in SECTIONS {
        out += &format!("\n[{section}]\n");
        for name in NAMES.iter().filter(|n| n.here && n.section == section) {
            let own = OWN_STRINGS.iter().map(|e| (e.0, e.1));
            let btops = DESCRIPTIONS.iter().map(|d| (d.0, d.1));
            let others = OTHER_WORDS.into_iter();
            let words = others.chain(own).chain(btops).find(|w| w.0 == name.btop);
            out.push('\n');
            for line in words.map_or("", |w| w.1).lines() {
                let line = line.trim_start_matches(['#', '*', ' ']).trim_end();
                let line = line.replace("True", "true").replace("False", "false");
                // btop says "cpu box" for all four
                let graphs_in = format!("graphs in {section} box");
                let line = line.replace("graphs in cpu box", &graphs_in);
                let line = line
                    .replace("\"true\"", "\"True\"")
                    .replace("\"false\"", "\"False\"");
                out += &format!("# {line}\n");
            }
            let value = match name.btop {
                "presets" => Value::List(Vec::new()),
                btop => in_our_format(btop, &config.get_as_string(btop)),
            };
            let value = toml::written(&value);
            out += &format!("#{} = {}\n", name.name, String::from_utf8_lossy(&value));
        }
    }
    out.push('\n');
    out += PRESETS_WORDS;
    let presets = ssplit(config.get_s("presets"), ' ');
    for (name, preset) in ["processes", "no-processes", "graphs"].iter().zip(&presets) {
        out += &format!("\n#[presets.{name}]\n");
        let lists = lists_of(preset).unwrap_or_default();
        for (key, list) in PRESET_KEYS
            .iter()
            .zip(&lists)
            .filter(|(_, l)| !l.is_empty())
        {
            out += &format!("#{}\n", String::from_utf8_lossy(&preset_line(key, list)));
        }
    }
    out
}

#[cfg(test)]
#[path = "config_toml_tests.rs"]
mod tests;
