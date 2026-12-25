// rtop's own (not ported). Copyright 2026 Alfredo Colangelo. Licensed under the Apache License, Version 2.0.

use std::path::PathBuf;

use super::*;

const EXAMPLE: &str = r##"# my settings

[general]
shown_boxes = ["cpu", "mem", "net", "proc", "gpu0"]   # a list
update_ms = 1_000        # a number
version_color = "#F7931E"
clock_format = '%H:%M \o/'
vim_keys = true

[cpu]
core_map = [
    "4:0",   # the first
    # the second
    '5:1',
]
graph_symbol = "tty"

# below
[processes]
sorting = "cpu direct"
proc_tree = true

[presets.work]
boxes = ["cpu", "proc"]   # two
moved = ["cpu"]
graph_symbols = ["cpu:block"]

[presets."at home"]
boxes = ["net"]
"##;

fn get(text: &str) -> HashMap<&'static str, String> {
    read(text.as_bytes()).values
}

fn reports(text: &str) -> Vec<(usize, String)> {
    let r = read(text.as_bytes());
    r.reports.into_iter().map(|r| (r.line, r.text)).collect()
}

/// <text> after these settings were changed to these values
fn changed(text: &str, changes: &[(&str, &str)]) -> String {
    let mut config = Config::new();
    let before = read(text.as_bytes()).values;
    before
        .iter()
        .for_each(|(name, value)| config.take(name, value));
    let kept = Kept {
        values: before,
        ..Kept::default()
    };
    changes
        .iter()
        .for_each(|(name, value)| config.take(name, value));
    let (new, refused) = config.changed_text(text.as_bytes(), &kept).unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    String::from_utf8(new).unwrap()
}

/// The lines that only the one or only the other has
fn differ(old: &str, new: &str) -> (Vec<String>, Vec<String>) {
    let only = |a: &str, b: &str| {
        let mut others: Vec<&str> = b.lines().collect();
        let mut mine = Vec::new();
        for line in a.lines() {
            match others.iter().position(|o| *o == line) {
                Some(i) => drop(others.remove(i)),
                None => mine.push(line.to_string()),
            }
        }
        mine
    };
    (only(old, new), only(new, old))
}

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rtop-toml-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rtop")).unwrap();
        Self(dir)
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.at(name)).unwrap()
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::create_dir_all(self.at(name).parent().unwrap()).unwrap();
        std::fs::write(self.at(name), text).unwrap();
    }
    /// A start without -c
    fn start(&self) -> (Config, Vec<String>) {
        let (mut config, mut reports) = (Config::new(), Vec::new());
        config.own = true;
        config.use_toml(&self.at("rtop"), Some(&self.at("btop")), &mut reports);
        load(&mut config, &mut reports);
        (config, reports)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn load(config: &mut Config, reports: &mut Vec<String>) {
    config.init_conf = true;
    let path = config.conf_file.clone().unwrap();
    config.load(&path, reports, &Term::new(), &Shared::default());
    config.init_conf = false;
}

#[test]
fn every_setting_has_one_name() {
    let described = DESCRIPTIONS.iter().map(|d| d.0);
    let all: Vec<&str> = described.chain(OWN_STRINGS.iter().map(|e| e.0)).collect();
    assert_eq!((NAMES.len(), all.len()), (91, 91));
    for btop in all {
        assert_eq!(NAMES.iter().filter(|n| n.btop == btop).count(), 1, "{btop}");
    }
    for n in NAMES.iter() {
        let same = |o: &&Name| (o.section, o.name) == (n.section, n.name);
        assert_eq!(NAMES.iter().filter(same).count(), 1, "{}", n.name);
        // btop's name leads to it from anywhere, unless the section has another setting of that name
        assert_eq!(find(Some(n.section), n.name).unwrap().btop, n.btop);
        assert_eq!(find(None, n.btop).unwrap().btop, n.btop);
    }
    assert_eq!(
        find(Some("cpu"), "graph_symbol").unwrap().btop,
        "graph_symbol_cpu"
    );
}

/// The table in the specification, where that is there
#[test]
fn the_names_are_those_of_the_specification() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let spec = docs.join("specs/rtop-toml.md");
    let Ok(spec) = std::fs::read_to_string(spec) else {
        return;
    };
    let table = spec
        .split("| btop | Section | Name | Default |")
        .nth(1)
        .unwrap();
    let rows = table.lines().skip(2).take_while(|l| l.starts_with('|'));
    let config = Config::new();
    let mut n = 0;
    for (row, name) in rows.zip(NAMES.iter()) {
        let cells: Vec<&str> = row.trim_matches('|').split(" | ").collect();
        let cells: Vec<&str> = cells.iter().map(|c| c.trim().trim_matches('`')).collect();
        assert_eq!(cells[..3], [name.btop, name.section, name.name]);
        if name.here && name.btop != "presets" {
            let default = in_our_format(name.btop, &config.get_as_string(name.btop));
            assert_eq!(cells[3].as_bytes(), toml::written(&default), "{row}");
        }
        n += 1;
    }
    assert_eq!(n, NAMES.len());
}

#[test]
fn every_kind_of_value() {
    for text in [EXAMPLE.to_string(), EXAMPLE.replace('\n', "\r\n")] {
        for text in [text.as_str(), text.trim_end(), &format!("\u{feff}{text}")] {
            assert_eq!(reports(text), [], "{text}");
            let v = get(text);
            for (name, value) in [
                ("shown_boxes", "cpu mem net proc gpu0"),
                ("update_ms", "1000"),
                ("version_color", "#F7931E"),
                ("clock_format", "%H:%M \\o/"),
                ("vim_keys", "True"),
                ("cpu_core_map", "4:0 5:1"),
                ("graph_symbol_cpu", "tty"),
                ("graph_symbol", "braille"),
                ("proc_sorting", "cpu direct"),
                ("proc_tree", "True"),
                ("presets", "cpu:1:block,proc:0:default net:0:default"),
                ("truecolor", "True"),
            ] {
                assert_eq!(v[name], value, "{name}");
            }
        }
    }
    let v = get("[cpu]\ncustom_cpu_name = \"a\\tb\\\"\\\\\\u00e9\\U0001F600\\e\"");
    assert_eq!(v["custom_cpu_name"], "a\tb\"\\\u{e9}\u{1F600}\u{1b}");
    // btop's one text for a list, btop's names above the first section and in quotes
    let v = get("shown_boxes = \"cpu proc\"\n'net_auto' = false # x\n[ network ]\n\"sync\"=false");
    assert_eq!(
        (v["shown_boxes"].as_str(), v["net_auto"].as_str()),
        ("cpu proc", "False")
    );
    assert_eq!(v["net_sync"], "False");
}

#[test]
fn a_mistake_is_reported_and_the_rest_counts() {
    let other = if cfg!(target_os = "linux") {
        ""
    } else {
        "freq_mode = \"range\"\n"
    };
    for (wrong, line, says) in [
        ("[cpus]\nupdate_ms = 5", 2, "no section is called [cpus]"),
        ("bottem = true", 2, "there is no setting bottem in [cpu]"),
        ("bottom = 1", 2, "bottom: true or false is needed"),
        (
            "bottom = True",
            2,
            "bottom: true and false are written in small letters",
        ),
        ("bottom = \"true\"", 2, "bottom: true or false is needed"),
        (
            "update_ms = \"100\"",
            2,
            "update_ms: a whole number without quotes is needed",
        ),
        (
            "update_ms = 50",
            2,
            "update_ms: Config value update_ms set too low (<100).",
        ),
        ("update_ms = 5.5", 2, "update_ms: only texts, whole numbers"),
        (
            "update_ms = 99999999999",
            2,
            "update_ms: Value out of range!",
        ),
        (
            "update_ms = 99999999999999999999",
            2,
            "update_ms: the number is too large",
        ),
        (
            "update_ms = 1000 2",
            2,
            "update_ms: something follows the end",
        ),
        ("net_download = -1", 2, "download: a number below 0"),
        ("update_ms =", 2, "update_ms: the value is missing"),
        ("update_ms", 2, "an equals sign is missing"),
        (
            "temp_scale = \"warm\"",
            2,
            "temp_scale: \"warm\" is none of celsius, fahrenheit",
        ),
        ("temp_scale = kelvin", 2, "temp_scale: a text needs quotes"),
        (
            "temp_scale = [\"kelvin\"]",
            2,
            "temp_scale: a text in quotes is needed",
        ),
        ("graph_symbol = \"x\"", 2, "graph_symbol: "),
        (
            "core_map = [\"4:a\"]",
            2,
            "core_map: Invalid formatting of cpu_core_map!",
        ),
        (
            "core_map = [\"4:0 5:1\"]",
            2,
            "core_map: \"4:0 5:1\" is empty or has a space in it",
        ),
        (
            "core_map = [\"4:0\",\n\"5:1\"",
            2,
            "core_map: a list without its end",
        ),
        (
            "core_map = [4]",
            2,
            "core_map: a list without its end, or something in it",
        ),
        (
            "shown_boxes = [\"cpu\", \"disk\"]",
            2,
            "shown_boxes: no box is called \"disk\"",
        ),
        ("sensor = \"Auto", 2, "sensor: a text without its end"),
        (
            "sensor = \"a\\q\"",
            2,
            "sensor: a \\ with a letter that means nothing",
        ),
        (
            "sensor = \"\\uD800\"",
            2,
            "sensor: a \\u that names no character",
        ),
        (
            "sensor = \"\"\"\nbottom = 5\n\"\"\"",
            2,
            "sensor: a text over several lines is not read",
        ),
        (
            "sensor = '''\n",
            2,
            "sensor: a text over several lines is not read",
        ),
        ("cpu.sensor = \"x\"", 2, "a name with a dot is not read"),
        ("?", 2, "a name is missing"),
        (
            "[[cpu]]\nbottom = 5",
            2,
            "[[ ]] is not read; what follows is passed over",
        ),
        ("[cpu\nbottom = 5", 2, "a section without its ]"),
        (
            "bottom = false\nbottom = true",
            3,
            "bottom stands in line 2 already, which counts",
        ),
        (
            "bottom = false\ncpu_bottom = true",
            3,
            "bottom stands in line 2 already",
        ),
        ("[presets]\nx = 1", 3, "there is no setting x"),
        ("[presets.a]", 2, "preset \"a\": needs boxes"),
        (
            "[presets.a]\nboxes = [\"cpu\", \"cpu\"]",
            2,
            "preset \"a\": the box \"cpu\" stands twice",
        ),
        (
            "[presets.a]\nboxes = [\"cpux\"]",
            2,
            "preset \"a\": no box is called \"cpux\"",
        ),
        ("[presets.a]\nboxes = \"cpu\"", 3, "boxes: a list is needed"),
        (
            "[presets.a]\nboxes = [\"cpu\"]\nmoved = [\"net\"]",
            2,
            "preset \"a\": moved: \"net\" is not in boxes",
        ),
        (
            "[presets.a]\nboxes = [\"cpu\"]\ngraph_symbols = [\"cpu\"]",
            2,
            "preset \"a\": graph_symbols: \"cpu\" is no box",
        ),
        (
            "[presets.a]\nboxes = [\"cpu\"]\nsize = 1",
            4,
            "a preset has no size, only boxes, moved",
        ),
        (
            "[presets.a]\nboxes = [\"cpu\"]\nboxes = []",
            4,
            "boxes stands twice in this preset",
        ),
        (
            "[presets.a]\nboxes = [\"cpu\"]\n[presets.a]\nboxes = []",
            4,
            "a second preset called \"a\"",
        ),
        ("presets = [\"cpu\"]", 2, "presets: a preset is a table"),
        (
            "presets = \"cpu\"",
            2,
            "presets: Malformatted preset in config value presets!",
        ),
    ] {
        let text = format!("[cpu]\n{wrong}\n[processes]\n{other}tree = true\n");
        let found = reports(&text);
        assert!(!found.is_empty(), "{wrong}");
        assert!(
            found[0].1.starts_with(says) && found[0].0 == line,
            "{wrong}: {found:?}"
        );
        let v = get(&text);
        assert_eq!(v["proc_tree"], "True", "{wrong}");
        for name in [
            "update_ms",
            "temp_scale",
            "cpu_core_map",
            "cpu_sensor",
            "cpu_bottom",
        ] {
            assert_eq!(
                v[name],
                Config::new().get_as_string(name),
                "{wrong}: {name}"
            );
        }
    }
    // a wrong first line does not hide a right second one
    assert_eq!(get("update_ms = 5\nupdate_ms = 500")["update_ms"], "500");
    // the tenth preset
    let ten: String = (0..10)
        .map(|i| format!("[presets.p{i}]\nboxes = [\"cpu\"]\n"))
        .collect();
    assert_eq!(
        reports(&ten),
        [(
            19,
            "preset \"p9\": the keys reach 9 presets, not more".into()
        )]
    );
    assert_eq!(get(&ten)["presets"].split(' ').count(), 9);
}

#[test]
fn a_save_changes_only_its_lines() {
    let only = |name: &str, value: &str, old: &[&str], new: &[&str]| {
        for eol in ["\n", "\r\n"] {
            let text = EXAMPLE.replace('\n', eol);
            let saved = changed(&text, &[(name, value)]);
            let (gone, came) = differ(&text, &saved);
            assert_eq!(
                (&gone[..], &came[..]),
                (
                    &old.iter().map(|s| s.to_string()).collect::<Vec<_>>()[..],
                    &new.iter().map(|s| s.to_string()).collect::<Vec<_>>()[..]
                ),
                "{name}"
            );
            assert_eq!(
                saved.matches('\n').count(),
                saved.matches(eol).count(),
                "{name}"
            );
            // and back again
            let before = &get(&text)[name];
            let back = changed(&saved, &[(name, before)]);
            assert_eq!(get(&back), get(&text), "{name}");
        }
    };
    only(
        "shown_boxes",
        "cpu",
        &["shown_boxes = [\"cpu\", \"mem\", \"net\", \"proc\", \"gpu0\"]   # a list"],
        &["shown_boxes = [\"cpu\"]   # a list"],
    );
    // to the default, in its line
    only(
        "update_ms",
        "2000",
        &["update_ms = 1_000        # a number"],
        &["update_ms = 2000        # a number"],
    );
    only(
        "proc_tree",
        "False",
        &["proc_tree = true"],
        &["proc_tree = false"],
    );
    // comments in a list move above it
    only(
        "cpu_core_map",
        "",
        &[
            "core_map = [",
            "    \"4:0\",   # the first",
            "    # the second",
            "    '5:1',",
            "]",
        ],
        &["# the first", "# the second", "core_map = []"],
    );
    // a new line, a new section
    only("proc_reversed", "True", &[], &["reversed = true"]);
    only(
        "net_iface",
        "en\"0",
        &[],
        &["", "[network]", "iface = \"en\\\"0\""],
    );
    let saved = changed(EXAMPLE, &[("cpu_bottom", "True"), ("cpu_sensor", "x")]);
    assert!(
        saved.contains(
            "graph_symbol = \"tty\"\nbottom = true\nsensor = \"x\"\n\n# below\n[processes]"
        )
    );
    // twice in a row, and to where it was
    assert_eq!(changed(&saved, &[]), saved);
    // no line end at the end, and an empty file
    assert_eq!(
        changed("[cpu]\nbottom = true", &[("cpu_sensor", "x")]),
        "[cpu]\nbottom = true\nsensor = \"x\"\n"
    );
    assert_eq!(
        changed("", &[("cpu_sensor", "x")]),
        "[cpu]\nsensor = \"x\"\n"
    );
    // a line that is wrong gets the new value; what is unknown stays
    assert_eq!(
        changed(
            "[general]\nupdate_ms = soon # x\nnew = [1]\n",
            &[("update_ms", "500")]
        ),
        "[general]\nupdate_ms = 500 # x\nnew = [1]\n"
    );
}

#[test]
fn presets_keep_their_names_and_places() {
    let to = |value: &str| changed(EXAMPLE, &[("presets", value)]);
    let (first, second) = ("cpu:1:block,proc:0:default", "net:0:default");
    let lines = |old: &[&str], new: &[&str], saved: &str| {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(differ(EXAMPLE, saved), (own(old), own(new)));
    };
    lines(
        &["graph_symbols = [\"cpu:block\"]"],
        &["graph_symbols = [\"cpu:tty\"]"],
        &to(&format!("cpu:1:tty,proc:0:default {second}")),
    );
    lines(
        &["boxes = [\"net\"]"],
        &["boxes = [\"net\", \"mem\"]", "moved = [\"mem\"]"],
        &to(&format!("{first} net:0:default,mem:1:default")),
    );
    lines(
        &["[presets.\"at home\"]", "boxes = [\"net\"]"],
        &[],
        &to(first),
    );
    let three = to(&format!("{first} {second} cpu:0:default"));
    lines(&[], &["", "[presets.3]", "boxes = [\"cpu\"]"], &three);
    assert!(three.ends_with("boxes = [\"net\"]\n\n[presets.3]\nboxes = [\"cpu\"]\n"));
    // none, and some again
    let none = to("");
    assert!(none.contains("vim_keys = true\npresets = []\n") && !none.contains("[presets"));
    let some = changed(&none, &[("presets", first)]);
    assert!(
        !some.contains("presets = ") && some.contains("[presets.1]\nboxes = [\"cpu\", \"proc\"]")
    );
    // what tables cannot say, and a line that is there stays a line
    let twice = to("cpu:0:tty,cpu:1:block");
    assert!(twice.contains("presets = \"cpu:0:tty,cpu:1:block\"\n") && !twice.contains("[presets"));
    assert!(changed(&twice, &[("presets", first)]).contains(&format!("presets = \"{first}\"\n")));
    // tables that do not count, because a line says none: the line takes the value
    let both = "[general]\npresets = []\n[presets.a]\nboxes = [\"cpu\"]\n";
    let new = changed(both, &[("presets", second)]);
    assert_eq!(new, both.replace("[]", "\"net:0:default\""));
    // a line that is wrong stays while tables count
    let wrong = both.replace("[]", "5");
    assert_eq!(
        changed(&wrong, &[("presets", second)]),
        wrong.replace("\"cpu\"", "\"net\"")
    );
    // btop's own three
    let default = Config::new().get_s("presets").to_string();
    assert_eq!(get(&to(&default))["presets"], default);
    // a file that has none
    assert_eq!(
        changed("", &[("presets", second)]),
        "[presets.1]\nboxes = [\"net\"]\n"
    );
    // a table with a mistake stays as it is
    let wrong = "[presets.1]\nboxes = 5\n";
    assert_eq!(
        changed(wrong, &[("presets", second)]),
        "[presets.1]\nboxes = 5\n\n[presets.2]\nboxes = [\"net\"]\n"
    );
}

/// Values that a setting can have: all of a fixed list, and some of everything else
fn samples(name: &str) -> Vec<String> {
    let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    if DEFAULT_BOOLS.iter().any(|e| e.0 == name) {
        return own(&["True", "False"]);
    }
    match name {
        "update_ms" => return own(&["100", "1234", "86400000"]),
        "proc_tree_auto_collapse" => return own(&["0", "7", "10000"]),
        "net_download" | "net_upload" => return own(&["0", "5", "2147483647"]),
        "shown_boxes" => return own(&["", "cpu", "proc cpu gpu0", " cpu", "cpu  mem", "cpu cpu "]),
        "cpu_core_map" => return own(&["", "4:0", "4:0 5:1", " 4:0  5:1 "]),
        "io_graph_speeds" => return own(&["", "/:20", "/mnt/a:100 /:20", "/:1  /:2"]),
        "version_color" => return own(&["theme", "grey", "#12abEF"]),
        "presets" => {
            return own(&[
                "",
                "cpu:0:default",
                "cpu:1:tty,mem:0:block net:1:braille",
                "cpu:0:tty,cpu:1:tty",
                " cpu:0:default",
                "cpu:0:default,,mem:0:tty",
                "gpu0:1:default,proc:1:default,mem:1:tty,net:0:block",
            ]);
        }
        _ => {}
    }
    if let Some(Choices::List(list)) = option(name).map(OptionDef::choices) {
        return own(list);
    }
    let mut texts: Vec<String> = own(&[
        "",
        " ",
        "a",
        "a b",
        " a  b ",
        "exclude=/boot /home",
        "\\",
        "\\n",
        "a\\",
        "'",
        "'''",
        "#",
        "a # b",
        "]",
        "=",
        "\u{e9}\u{65e5}",
        "a\nb",
        "\t",
        "\r",
        "a\r\nb",
        "\u{1}\u{1b}[31m\u{7f}",
        "%d/%m",
    ]);
    texts.push(crate::tools::from_bytes(b"caf\xe9 \xff\x80"));
    texts
}

#[test]
fn from_btops_format_and_back_every_setting_is_the_same() {
    let folder = Folder::new("back");
    let mut n = 0;
    for name in NAMES.iter().filter(|n| n.here) {
        for value in samples(name.btop) {
            let mut config = Config::new();
            config.own = true;
            config.take(name.btop, &value);
            let conf = config.current_config();
            std::fs::write(folder.at("rtop/rtop.conf"), crate::tools::to_bytes(&conf)).unwrap();
            let _ = std::fs::remove_file(folder.at("rtop/rtop.toml"));
            let (made, reports) = folder.start();
            assert_eq!(reports, Vec::<String>::new(), "{}: {value:?}", name.btop);
            // the start after it reads what the first one wrote
            let (again, reports) = folder.start();
            assert_eq!(reports, Vec::<String>::new(), "{}: {value:?}", name.btop);
            for c in [&made, &again] {
                assert_eq!(c.current_config(), conf, "{}: {value:?}", name.btop);
            }
            let text = std::fs::read(folder.at("rtop/rtop.toml")).unwrap();
            assert_eq!(
                text.split(|&c| c == b'\n').count() > 3,
                value != Config::new().get_as_string(name.btop)
            );
            n += 1;
        }
        // and what btop's format cannot hold
        if samples(name.btop).contains(&"'''".to_string()) {
            for value in ["\"", "a\"b\\\"", "\"\"\""] {
                let text = changed(EXAMPLE, &[(name.btop, value)]);
                assert_eq!(get(&text)[name.btop], value);
            }
        }
    }
    assert!(n > 300, "{n}");
}

#[test]
fn the_first_start_takes_over_the_old_file() {
    let folder = Folder::new("first");
    let conf = |c: &[(&str, &str)]| {
        let mut config = Config::new();
        c.iter().for_each(|(n, v)| config.take(n, v));
        config.current_config()
    };
    // from neither
    let (config, reports) = folder.start();
    assert!(reports.is_empty() && config.get_i("update_ms") == 2000);
    assert_eq!(folder.text("rtop/rtop.toml"), format!("{FIRST_LINE}\n"));
    // from btop's
    let btops = conf(&[("update_ms", "1500"), ("proc_sorting", "cpu direct")]);
    folder.write("btop/btop.conf", &btops);
    assert_eq!(
        folder.start().0.get_i("update_ms"),
        2000,
        "the file that is there counts"
    );
    std::fs::remove_file(folder.at("rtop/rtop.toml")).unwrap();
    assert_eq!(folder.start().0.get_i("update_ms"), 1500);
    let made = format!(
        "{FIRST_LINE}\n\n[general]\nupdate_ms = 1500\n\n[processes]\nsorting = \"cpu direct\"\n"
    );
    assert_eq!(folder.text("rtop/rtop.toml"), made);
    // rtop's own goes first; a value that is none is reported
    let own = conf(&[("update_ms", "700"), ("temp_scale", "warm")]) + "vim_keys = maybe\n";
    folder.write("rtop/rtop.conf", &own);
    std::fs::remove_file(folder.at("rtop/rtop.toml")).unwrap();
    let (mut config, reports) = folder.start();
    assert_eq!(
        (config.get_i("update_ms"), config.get_s("temp_scale")),
        (700, "celsius")
    );
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert!(
        reports[0].contains("vim_keys") && reports[1].contains("temp_scale: \"warm\" is none of")
    );
    // the old files are only read, and nothing changed means nothing written
    config.save_on_exit().unwrap();
    assert_eq!(
        folder.text("rtop/rtop.toml"),
        format!("{FIRST_LINE}\n\n[general]\nupdate_ms = 700\n")
    );
    assert_eq!(
        (folder.text("btop/btop.conf"), folder.text("rtop/rtop.conf")),
        (btops, own)
    );
}

#[test]
fn a_folder_that_takes_no_file_loses_no_settings() {
    use std::os::unix::fs::PermissionsExt;
    let folder = Folder::new("locked");
    folder.write("rtop/rtop.conf", "update_ms = 700\n");
    let rights = |mode| {
        std::fs::set_permissions(folder.at("rtop"), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    rights(0o555);
    let (mut config, reports) = folder.start();
    let made = folder.at("rtop/rtop.toml").exists(); // root may
    assert_eq!(
        (config.get_i("update_ms"), reports.len()),
        (700, usize::from(!made))
    );
    config.set_b("vim_keys", true);
    assert_eq!(config.save_on_exit().is_ok(), made);
    rights(0o755);
    // it is made at the end if it can be then
    config.save_on_exit().unwrap();
    let v = get(&folder.text("rtop/rtop.toml"));
    assert_eq!(
        (v["update_ms"].as_str(), v["vim_keys"].as_str()),
        ("700", "True")
    );
}

#[test]
fn what_another_program_changed_meanwhile_stays() {
    let folder = Folder::new("meanwhile");
    folder.write("rtop/rtop.toml", EXAMPLE);
    let (mut config, _) = folder.start();
    config.set_i("update_ms", 300);
    let edited = EXAMPLE
        .replace("vim_keys = true", "vim_keys = false # no")
        .replace("[cpu]", "[cpu]\nbottom = true");
    folder.write("rtop/rtop.toml", &edited);
    config.save_on_exit().unwrap();
    assert_eq!(
        folder.text("rtop/rtop.toml"),
        edited.replace("1_000 ", "300 ")
    );
    // on and off again is no change; neither is a box that this machine lacks
    let (mut config, _) = folder.start();
    config.flip("vim_keys");
    config.flip("vim_keys");
    config.set_default_boxes(&Shared::default());
    folder.write("rtop/rtop.toml", "# other\n");
    config.save_on_exit().unwrap();
    assert_eq!(folder.text("rtop/rtop.toml"), "# other\n");
    // saved once when saving is turned off, and after it is turned on again
    config.set_b("save_config_on_exit", false);
    config.write().unwrap();
    config.set_b("save_config_on_exit", true);
    config.save_on_exit().unwrap();
    assert_eq!(
        folder.text("rtop/rtop.toml"),
        "# other\n\n[general]\nsave_config_on_exit = true\n"
    );
}

#[test]
fn a_reload_takes_the_defaults_for_what_is_gone() {
    let folder = Folder::new("reload");
    folder.write("rtop/rtop.toml", EXAMPLE);
    let (mut config, mut reports) = folder.start();
    assert!(config.get_b("vim_keys"));
    folder.write("rtop/rtop.toml", "update_ms = 9\nshown_boxes = []\n");
    load(&mut config, &mut reports);
    assert!(!config.get_b("vim_keys") && config.get_i("update_ms") == 2000);
    assert_eq!(config.get_s("shown_boxes"), "");
    assert_eq!(
        reports,
        ["rtop.toml line 1: update_ms: Config value update_ms set too low (<100)."]
    );
    // a value that cannot be saved does not keep the others from it
    config.set_i("update_ms", 90_000_000);
    config.set_b("vim_keys", true);
    assert!(config.save_on_exit().unwrap_err().contains("update_ms: "));
    assert_eq!(
        folder.text("rtop/rtop.toml"),
        "update_ms = 9\nshown_boxes = []\n\n[general]\nvim_keys = true\n"
    );
}

#[test]
fn a_file_that_cannot_be_read_is_never_written() {
    let folder = Folder::new("unreadable");
    std::fs::create_dir_all(folder.at("rtop/rtop.toml/x")).unwrap();
    let (mut config, reports) = folder.start();
    assert_eq!(reports.len(), 1, "{reports:?}");
    config.set_b("vim_keys", true);
    config.save_on_exit().unwrap();
    assert!(folder.at("rtop/rtop.toml/x").is_dir());
}

#[test]
fn the_default_text_says_the_defaults() {
    let text = default_text();
    let defaults = get("");
    assert_eq!((reports(&text), get(&text)), (vec![], defaults.clone()));
    let bare = |l: &str| match l.strip_prefix('#') {
        Some(rest) if !rest.starts_with(' ') && !rest.is_empty() => rest.to_string(),
        _ => l.to_string(),
    };
    let all: Vec<String> = text
        .lines()
        .map(bare)
        .filter(|l| l != "presets = []")
        .collect();
    let all = all.join("\n");
    assert_eq!((reports(&all), get(&all)), (vec![], defaults));
    let here = NAMES.iter().filter(|n| n.here).count();
    let own = read(all.as_bytes()).counts.len();
    assert_eq!(own, here - 1, "every setting but presets has its line");
    let long = text.lines().find(|l| l.chars().count() > 180);
    assert_eq!(long, None);
}

/// Damaged files: bytes changed, cut, doubled, lines swapped. Nothing crashes; a change is saved, and all lines but its own stay
#[test]
fn damaged_files_lose_nothing() {
    std::thread::scope(|scope| {
        (0..8).for_each(|part| drop(scope.spawn(move || damaged_files(part))));
    });
}

/// 2,500 files, others for each <part>
fn damaged_files(part: u64) {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64 ^ (part << 32);
    let mut random = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let full = default_text().replace("\n#", "\n");
    let changes: [(&'static str, &str); 7] = [
        ("update_ms", "777"),
        ("shown_boxes", "net cpu"),
        ("cpu_core_map", "9:9"),
        ("net_iface", "\" # ] ["),
        ("proc_tree", "True"),
        ("graph_symbol_cpu", "block"),
        ("presets", "mem:1:tty net:0:default cpu:0:default"),
    ];
    let bits = b"\"'[]=#\\\n\r ,.{}\0\xffa1-";
    let not_saved = (0..2_500).filter(|round| {
        let mut text = if round % 10 == 0 {
            full.clone()
        } else {
            EXAMPLE.to_string()
        }
        .into_bytes();
        if round % 3 == 0 {
            text = String::from_utf8(text)
                .unwrap()
                .replace('\n', "\r\n")
                .into_bytes();
        }
        for _ in 0..=random(6) {
            let (at, len) = (random(text.len()), random(30));
            let to = (at + len).min(text.len());
            match random(5) {
                0 if !text.is_empty() => text[at] = bits[random(bits.len())],
                1 => text.insert(at, bits[random(bits.len())]),
                2 => drop(text.drain(at..to)),
                3 => {
                    let part = text[at..to].to_vec();
                    let at = random(text.len());
                    text.splice(at..at, part);
                }
                _ => {
                    let mut lines: Vec<Vec<u8>> =
                        text.split(|&c| c == b'\n').map(<[u8]>::to_vec).collect();
                    let (a, b) = (random(lines.len()), random(lines.len()));
                    lines.swap(a, b);
                    text = lines.join(&b'\n');
                }
            }
        }
        let r = read(&text);
        let (name, value) = changes[random(changes.len())];
        let mut config = Config::new();
        r.values
            .iter()
            .for_each(|(name, value)| config.take(name, value));
        config.take(name, value);
        let kept = Kept {
            values: r.values.clone(),
            ..Kept::default()
        };
        let (new, _) = match config.changed_text(&text, &kept) {
            Ok(new) => new,
            Err(why) => {
                println!(
                    "part {part}, round {round}, {name}: {why}
{}",
                    String::from_utf8_lossy(&text)
                );
                return true;
            }
        };
        let mut want = r.values.clone();
        want.insert(name, value.to_string());
        assert_eq!(read(&new).values, want);
        // every line stays, in its order, but those of the setting itself
        let mut own: Vec<std::ops::Range<usize>> = r
            .counts
            .get(name)
            .map(|&i| r.lines[i].span.clone())
            .into_iter()
            .collect();
        if name == "presets" {
            for t in r.good_tables.iter().map(|&t| &r.tables[t]) {
                own.extend(
                    t.keys
                        .iter()
                        .flatten()
                        .chain([&t.head])
                        .map(|&i| r.lines[i].span.clone()),
                );
            }
        }
        let trim = |l: &[u8]| l.strip_suffix(b"\r").unwrap_or(l).to_vec();
        let mut left = new.split(|&c| c == b'\n').map(trim);
        let mut start = 0;
        for line in text.split(|&c| c == b'\n') {
            if !own.iter().any(|o| o.contains(&start)) {
                let line = trim(line);
                assert!(
                    left.any(|l| l == line),
                    "part {part}, round {round}, {name}: {} is gone\n{}\n--- now\n{}",
                    line.escape_ascii(),
                    String::from_utf8_lossy(&text),
                    String::from_utf8_lossy(&new)
                );
            }
            start += line.len() + 1;
        }
        false
    });
    let not_saved: Vec<i32> = not_saved.collect();
    assert!(
        not_saved.is_empty(),
        "{} not saved, the first: {:?}",
        not_saved.len(),
        &not_saved[..not_saved.len().min(9)]
    );
}
