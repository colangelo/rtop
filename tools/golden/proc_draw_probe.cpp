// Records what btop v1.4.8's own Input::process, Proc::selection and Proc::draw make of made-up processes, settings and
// keys, as tests/golden/proc_draw.tsv, with the menus it opens. One row per step: case, step, the key ("-": none), what
// the key asks of the next tree, the settings after it, the length and FNV-1a hash of the frame (0 when nothing was
// drawn), hashes of the mouse's buttons and of the menu, and the signals and nice values sent.
// `proc_draw CASE STEP` prints that frame itself, to look into a mismatch.
// Linked by build.sh against btop's unmodified btop_input.cpp, btop_menu.cpp, btop_draw.cpp, btop_theme.cpp, btop_config.cpp and
// btop_tools.cpp. src/draw_proc_golden.rs makes the same processes from the same random numbers: keep both in step
// (rtop, Apache-2.0; original, not ported).
#include <algorithm>
#include <cerrno>
#include <clocale>
#include <cstdio>
#include <cstdlib>

#include "btop_config.hpp"
#include "btop_draw.hpp"
#include "btop_input.hpp"
#include "btop_log.hpp"
#include "btop_menu.hpp"
#include "btop_shared.hpp"
#include "btop_theme.hpp"
#include "btop_tools.hpp"

void clean_quit(int) { exit(1); }
namespace Global { atomic<bool> resized; string overlay, clock, exit_error_msg; extern const string Version {"1.4.8"}; extern const vector<array<string, 2>> Banner_src {{"#E62525", "x"}};
	uid_t real_uid; atomic<bool> init_conf; }
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Logger { const vector<string> log_levels; void set_log_level(std::string_view) {} }
namespace Input { extern array<int, 2> mouse_pos; extern bool dragging_scroll; }
namespace Runner { Tools::atomic_waiting_lock active; atomic<bool> stopping, redraw; bool pause_output; }
namespace Shared { long coreCount = 14; }
static uint64_t total_mem;
namespace Mem { bool has_swap = true; uint64_t get_totalMem() { return total_mem; } }
namespace Gpu { vector<string> gpu_names; vector<int> gpu_b_height_offsets; }
namespace Tools { double system_uptime() { return 0; } }
namespace Cpu { bool got_sensors = true, has_battery = false; vector<string> available_fields, available_sensors; std::unordered_map<int, int> core_mapping;
	auto get_core_mapping() -> std::unordered_map<int, int> { return {}; } string cpuName = "M4 Pro"; string get_cpuHz() { return "2.4"; } }
namespace Net { bool rescale; string selected_iface; vector<string> interfaces; std::unordered_map<string, net_info> current_net; }
namespace Proc {
	atomic<int> numpids; detail_container detailed;
	int collapse = -1, expand = -1, toggle_children = -1, collapse_all = -1;
	const vector<string> sort_vector {"pid", "name", "command", "threads", "user", "memory", "cpu direct", "cpu lazy"};
}

static string calls;  // what the menus did to processes; some signals are refused
bool Proc::set_priority(pid_t pid, int nice) { calls += fmt::format("n{},{} ", pid, nice); return pid % 2; }
extern "C" int kill(pid_t pid, int signal) {
	calls += fmt::format("k{},{} ", pid, signal);
	errno = std::initializer_list<int> {0, EPERM, ESRCH, EINVAL, 99, 0}.begin()[pid % 6];
	return errno == 0 ? 0 : -1;
}

static uint32_t state = 20261224;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static const char* pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }

static const auto SORTINGS = {"pid", "name", "command", "threads", "user", "memory", "cpu direct", "cpu lazy"};
static const char* PLAIN[] = {"rtop", "launchd", "--type=renderer", "/usr/libexec/", "Google Chrome Helper", " ", "-x", "1234567", "a", "com.apple.WebKit"};
// wide, combining, zero-width, control and other characters of 2, 3 and 4 bytes
static const char* STRANGE[] = {"日本語", "漢字かな交じり文", "🚀", "👨‍👩‍👧", "🇮🇹", "❤️", "e\u0301", "é", "ß", "한국어", "Ｗｉｄｅ", "tab\there", "new\nline", "\x1b[31m",
	"\x01\x1f", "\x7f", "\u0085", "\u200b", "\ufeff", "\ue000", "─│", "𝔘", "ไทย", "نص", "\xff", "\xe6\x97"};

static string text(int parts, bool strange) {
	string out;
	for (int i = 0; i < parts; i++) out += strange and rnd(3) == 0 ? STRANGE[rnd(std::size(STRANGE))] : PLAIN[rnd(std::size(PLAIN))];
	return out;
}

// New values, as an update brings them. Many sit on an edge of a rule.
static void measure(Proc::proc_info& p) {
	static const double cpus[] = {0.004, 0.005, 0.04, 0.05, 0.099, 0.1, 0.5, 4.99, 4.996, 5, 9.99, 9.994, 9.996, 10, 10.05, 49.5, 99.94, 99.96, 99.994, 99.996, 100,
		100.5, 999.9, 999.994, 999.996, 1000, 1400, 9999.99, 9999.996, 10000, 12345, 99960, 99999, 100000, 123456, 1000000};
	const int cpu = rnd(8);
	p.cpu_p = cpu < 3 ? 0 : cpu < 5 ? cpus[rnd(std::size(cpus))] : cpu == 5 ? rnd(1000) / 1000.0 : cpu == 6 ? rnd(10000) / 100.0 : rnd(160000) / 100.0;
	const int mem = rnd(8);
	p.mem = mem == 0 ? 0 : mem == 1 ? rnd(4096) : mem == 2 ? rnd(1000000) * 1024ull : mem == 3 ? rnd(1000000) * 131072ull
		: mem == 4 ? total_mem / 100 * rnd(250) : total_mem / 10000 * rnd(1200);
	const int threads = rnd(8);
	p.threads = threads == 0 ? 9990 + rnd(20) : threads == 1 ? rnd(2000000) : threads == 2 ? 0 : 1 + rnd(400);
}

// A process that starts: its pid may have been another's before
static Proc::proc_info arrive(size_t pid) {
	Proc::proc_info p;
	p.pid = pid;
	const bool strange = rnd(2);
	const int name = rnd(4), cmd = rnd(4) == 0 ? rnd(40) : rnd(8);
	p.name = text(name, strange);
	p.cmd = text(cmd, strange);
	p.short_cmd = rnd(3) == 0 ? p.name : text(rnd(3), strange);
	p.user = pick({"root", "ac", "", "_spotlight", "_windowserver", "abcd", "abcde", "abcdef", "tenletters", "elevenchars", "a.very.long.user.name", "josé"});
	p.p_nice = rnd(41) - 20;
	measure(p);
	return p;
}

static vector<Proc::proc_info> plist;
static int count, rows, hides;
static bool was_tree, drawn;
static string was_filter, frame;

static void fill() {
	const auto taken = [&](size_t pid) { return std::ranges::any_of(plist, [&](const auto& p) { return p.pid == pid; }); };
	const int pids = 1 + count * 2;  // few enough that pids come back
	while (static_cast<int>(plist.size()) < count) {
		size_t pid = 1 + rnd(pids);
		while (taken(pid)) pid = pid % pids + 1;
		if (pid % 5 == 0) pid += 90000;  // a longer one
		if (taken(pid)) continue;
		plist.push_back(arrive(pid));
	}
}

// Which processes show, and the lines in front of them in the tree
static void arrange() {
	int shown = 0;
	for (auto& p : plist) {
		const bool hidden = hides > 0 and rnd(hides) == 0;
		p.filtered = hidden and (not was_tree or rnd(2));
		p.tree_index = hidden ? plist.size() : shown;
		if (not hidden) shown++;
		if (not was_tree) continue;
		p.depth = rnd(4) == 0 ? rnd(30) : rnd(5);
		p.prefix.clear();
		for (size_t i = 0; i < p.depth; i++) p.prefix += pick({"   ", " │ "});
		p.prefix += pick({"[+]─", "[-]─", " └─", " ├─"});
	}
	Proc::numpids = shown + (rnd(12) == 0 ? rnd(3) : 0);  // btop counts some processes that it hides
}

static void details(const Proc::proc_info& p) {
	auto& d = Proc::detailed;
	if (d.last_pid != p.pid) { d = {}; d.last_pid = p.pid; }
	d.entry = p;
	if (rnd(3) == 0) d.entry.cpu_p = std::initializer_list<double> {9.994, 9.995, 9.996, 99.94, 99.95, 99.96, 1400}.begin()[rnd(7)];
	d.cpu_percent.push_back(std::clamp(static_cast<long long>(round(d.entry.cpu_p)), 0ll, 100ll));
	while (static_cast<int>(d.cpu_percent.size()) > Proc::width) d.cpu_percent.pop_front();
	d.elapsed = pick({"00:00:01", "12:34:56", "1d 02:03", "123d 23:59"});
	if (d.parent.empty()) {  // one number after the other: compilers differ in the order of arguments
		const int parts = rnd(3); d.parent = text(parts, rnd(2));
	}
	d.status = pick({"Running", "Running", "Sleeping", "Idle", "Stopped", "Unknown"});
	d.io_read = pick({"", "0 Byte", "1.23 GiB"}); d.io_write = pick({"", "12 KiB", "1023 Byte"});
	d.memory = pick({"0 Byte", "1.23 GiB", "999 MiB"});
	d.mem_bytes.push_back(p.mem);
	while (static_cast<int>(d.mem_bytes.size()) > Proc::width) d.mem_bytes.pop_front();
	if (d.first_mem == -1 or d.first_mem < d.mem_bytes.back() / 2 or d.first_mem > d.mem_bytes.back() * 4) {
		d.first_mem = std::min(static_cast<uint64_t>(d.mem_bytes.back()) * 2, total_mem);
		Proc::redraw = true;
	}
}

// What a collect does, with made-up results
static void collect(bool no_update, bool first) {
	if (not no_update and not first) {
		// some leave, some arrive or come back, the order changes
		std::erase_if(plist, [&](const auto&) { return rnd(12) == 0; });
		if (rnd(6) == 0) {
			const int fewer = rnd(count + 3); count = fewer + (count > rows ? rnd(rows) : 0);
		}
		if (static_cast<int>(plist.size()) > count) plist.resize(count);
		for (auto& p : plist) if (rnd(3) != 0) measure(p);
		fill();
		if (not plist.empty()) std::ranges::rotate(plist, plist.begin() + rnd(plist.size()));
	}
	if (not no_update or was_tree != Config::getB("proc_tree") or was_filter != Config::getS("proc_filter")) {
		was_tree = Config::getB("proc_tree"); was_filter = Config::getS("proc_filter");
		arrange();
	}
	const size_t pid = Config::getI("detailed_pid");
	if (not Config::getB("show_detailed") or (no_update and pid == Proc::detailed.last_pid)) return;
	const auto p = std::ranges::find(plist, pid, &Proc::proc_info::pid);
	if (p != plist.end()) details(*p);
	else if (not no_update and Proc::detailed.status != "Dead") { Proc::detailed.status = "Dead"; Proc::redraw = true; }
}

namespace Runner {
	void run(const string& box, bool no_update, bool force_redraw) {
		Config::unlock();
		Config::lock();
		if (box != "proc" and box != "all") return;
		collect(no_update, false);
		frame = Proc::draw(plist, force_redraw, no_update);
		drawn = true;
	}
}

int main(int argc, char** argv) {
	const int want_case = argc > 2 ? atoi(argv[1]) : -1, want_step = argc > 2 ? atoi(argv[2]) : -1;
	if (not setlocale(LC_ALL, "en_US.UTF-8")) return 1;
	Theme::theme_dir = BTOP_THEMES;
	Theme::updateThemes();
	for (int n = 0; n < 500; n++) {
		for (const char* key : {"cpu_bottom", "mem_below_net", "proc_left", "rounded_corners", "truecolor", "theme_background", "vim_keys",
				"proc_reversed", "proc_per_core", "proc_mem_bytes", "proc_tree", "proc_follow_detailed"})
			Config::bools[key] = rnd(2);
		for (const char* key : {"proc_colors", "proc_gradient", "proc_cpu_graphs"}) Config::bools[key] = rnd(4) != 0;
		for (const char* key : {"tty_mode", "pause_proc_list", "proc_filtering"}) Config::bools[key] = rnd(8) == 0;
		for (const char* key : {"show_detailed", "follow_process", "proc_banner_shown", "should_selection_return_to_followed", "update_following"})
			Config::bools[key] = false;
		for (const char* key : {"detailed_pid", "followed_pid", "proc_followed", "restore_detailed_pid", "proc_last_selected"}) Config::ints[key] = 0;
		Config::bools["base_10_sizes"] = rnd(4) == 0;
		Config::bools["lowcolor"] = not Config::bools["truecolor"];
		Config::strings["graph_symbol"] = pick({"braille", "block", "tty"});
		Config::strings["graph_symbol_proc"] = pick({"default", "default", "braille", "block", "tty"});
		Config::strings["color_theme"] = pick({"Default", "Default", "TTY", "nord", "gruvbox_dark", "greyscale", "whiteout", "dracula", "HotPurpleTrafficLight"});
		Config::strings["proc_sorting"] = pick(SORTINGS);
		Config::strings["proc_filter"] = rnd(3) != 0 ? "" : text(1 + rnd(3), false);
		Proc::filter = Draw::TextEdit {Config::strings["proc_filter"]};
		Config::strings["shown_boxes"] = pick({"cpu mem net proc", "cpu mem net proc", "proc", "cpu proc", "mem proc", "net proc", "cpu net proc"});
		// real sizes, any size, or one that puts the box's width (55 % of the screen beside mem or net) near a limit of the layout
		const int sizes[6][2] = {{80, 24}, {90, 40}, {120, 40}, {125, 49}, {160, 50}, {230, 71}};
		const int size = rnd(4);
		if (size == 0) {
			const int real = rnd(6);
			Term::width = sizes[real][0]; Term::height = sizes[real][1];
		}
		else {
			Term::width = size == 1 ? 80 + rnd(151) : 95 + rnd(50);
			Term::height = 24 + rnd(48);
		}
		total_mem = (8ull << 30) << rnd(7);
		Theme::setTheme();
		Global::resized = rnd(3) == 0;  // calcSizes then keeps the graphs
		Draw::calcSizes();
		Global::resized = false;

		// How many processes: none, one, some rows, about as many as the rows, a bit more, or many more
		rows = Proc::select_max;
		const int crowd = rnd(8);
		count = crowd == 0 ? 0 : crowd == 1 ? 1 : crowd == 2 ? rnd(rows) : crowd == 3 ? rows : crowd == 4 ? rows - 1 + rnd(3) : crowd == 5 ? rows + rnd(20)
			: rows * 2 + rnd(600);
		hides = std::initializer_list<int> {0, 0, 5, 2}.begin()[rnd(4)];  // one of <hides> processes is hidden
		plist.clear();
		fill();
		const int view = rnd(4);
		Config::ints["proc_start"] = view == 0 ? 0 : view == 1 ? std::max(0, count - rows) : rnd(count + 5);
		const int chosen = rnd(5);
		Config::ints["proc_selected"] = chosen == 0 ? 0 : chosen == 1 ? 1 : chosen == 2 ? rows : rnd(rows + 3);

		const int steps = n % 40 == 39 ? 260 : 16;  // the long ones see the graphs of dead processes cleared out
		for (int step = 0; step < steps; step++) {
			string key = "-";
			drawn = false; frame.clear();
			const bool redraw = rnd(10) == 0;
			const int action = step == 0 ? 0 : rnd(12);
			Config::unlock();
			if (action < 4) {
				// an update, or the same data once more
				const bool same = action == 3;
				Config::lock();
				collect(same, step == 0);
				frame = Proc::draw(plist, redraw, same);
				drawn = true;
			}
			else if (action == 4) {
				// a setting changes: btop draws the box anew with the same data
				const char* setting = pick({"proc_reversed", "proc_per_core", "proc_colors", "proc_gradient", "proc_mem_bytes", "proc_cpu_graphs", "vim_keys",
					"base_10_sizes", "proc_follow_detailed"});
				Config::bools[setting] = not Config::bools[setting];
				Config::strings["proc_sorting"] = pick(SORTINGS);
				Runner::run("proc", true, true);
			}
			else if (Menu::active) {
				key = pick({"up", "down", "left", "right", "h", "j", "k", "l", "1", "2", "3", "6", "0", "-", "backspace", "tab", "x", "button_9", "button_17",
					"enter", "enter", "space", "escape", "q", "y", "n", "button1", "button2", "mouse_click"});
				Menu::process(key);
			}
			else {
				if (rnd(6) == 0) Config::ints["proc_last_selected"] = rnd(rows + 1);
				if (rnd(8) == 0) Config::ints["proc_selected"] = rnd(rows + 1);  // a click
				if (not Config::bools["proc_filtering"] and rnd(4) == 0) {
					// anywhere, near the scroll bar, or on the selected line
					using namespace Proc;
					int col, line;
					switch (rnd(3)) {
						case 0: col = x - 1 + rnd(width + 3); line = y - 1 + rnd(height + 3); break;
						case 1: col = x + width - 3 + rnd(3); line = y + rnd(height); break;
						default: line = y + (Config::bools["show_detailed"] ? 8 : 0) + 1 + Config::ints["proc_selected"]; col = x + 1 + rnd(24);
					}
					Input::mouse_pos = {col, line};
					if (rnd(5) == 0) Input::dragging_scroll = false;
					key = pick({"mouse_click", "mouse_click", "mouse_click", "mouse_scroll_up", "mouse_scroll_down", "mouse_drag"});
				}
				else key = Config::bools["proc_filtering"]
					? pick({"a", "p", "Q", "7", "!", "é", "日", "space", "backspace", "delete", "left", "right", "home", "end", "f5", "enter", "escape", "down"})
					: rnd(3) == 0 ? pick({"up", "up", "down", "down", "down", "page_up", "page_down", "home", "end", "j", "k", "g", "G", "x"})
					: pick({"left", "right", "h", "l", "f", "/", "e", "E", "u", "u", "F", "F", "F", "r", "c", "%", "delete", "enter", "enter", "enter", "info_enter",
						"+", "-", "=", "space", "C", "t", "k", "K", "s", "s", "N"});
				if (key == "h" and not Config::bools["vim_keys"]) key = "x";  // help
				Input::process(key);
			}
			Config::unlock();  // takes over what the frame changed
			const string asked = fmt::format("{}:{}:{}:{}", Proc::collapse, Proc::expand, Proc::toggle_children, Proc::collapse_all);
			Proc::collapse = Proc::expand = Proc::toggle_children = Proc::collapse_all = -1;
			string settings;
			for (const char* name : {"proc_start", "proc_selected", "proc_last_selected", "selected_pid", "selected_depth", "detailed_pid", "followed_pid",
					"proc_followed", "restore_detailed_pid"})
				settings += fmt::format("{}:", Config::ints.at(name));
			for (const char* name : {"show_detailed", "follow_process", "proc_banner_shown", "should_selection_return_to_followed", "update_following",
					"pause_proc_list", "proc_filtering", "proc_tree", "proc_reversed", "proc_per_core", "proc_mem_bytes"})
				settings += Config::bools.at(name) ? '1' : '0';
			settings += ":" + Config::strings.at("proc_sorting") + ":" + Config::strings.at("proc_filter");
			uint64_t hash = 14695981039346656037ull, name = hash;
			for (unsigned char c : frame) hash = (hash ^ c) * 1099511628211ull;
			for (unsigned char c : Config::strings.at("selected_name")) name = (name ^ c) * 1099511628211ull;
			const auto map = [](const auto& mappings, bool all) {
				vector<string> buttons;
				for (const auto& [name, at] : mappings)
					if (all or name.size() > 1 or not string("mp+-ibnzayd").contains(name)) buttons.push_back(fmt::format("{}:{},{},{},{}", name, at.line, at.col, at.height, at.width));
				std::ranges::sort(buttons);
				string out;
				for (const auto& b : buttons) out += (out.empty() ? "" : " ") + b;
				return out;
			};
			uint64_t boxes = 14695981039346656037ull, menu = boxes;
			for (unsigned char c : map(Input::mouse_mappings, false) + "|" + map(Menu::mouse_mappings, true)) boxes = (boxes ^ c) * 1099511628211ull;
			for (unsigned char c : Global::overlay) menu = (menu ^ c) * 1099511628211ull;
			if (Input::dragging_scroll) calls += "drags";
			if (want_case < 0) printf("%d\t%d\t%s\t%s\t%s\t%016llx\t%zu\t%016llx\t%016llx\t%016llx\t%s\n", n, step, key.c_str(), asked.c_str(), settings.c_str(),
				static_cast<unsigned long long>(name), frame.size(), static_cast<unsigned long long>(drawn ? hash : 0),
				static_cast<unsigned long long>(boxes), static_cast<unsigned long long>(menu), calls.c_str());
			else if (n == want_case and step == want_step) fputs((frame + Global::overlay).c_str(), stdout);
			calls.clear();
		}
		while (Menu::active) Menu::process("escape");
		Config::unlock();
		calls.clear();
	}
}
