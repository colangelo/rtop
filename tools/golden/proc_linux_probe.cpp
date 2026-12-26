// Records what btop v1.4.8's own Linux Proc::collect makes of made-up /proc trees, as tests/golden/proc_linux.tsv.
// Linked by linux.sh against btop's unmodified linux/btop_collect.cpp, btop_shared.cpp and btop_tools.cpp; getpwuid is
// replaced with ld's --wrap. The trees are real files below a temporary folder, read as a user who is not root, so a
// refused file is refused. (rtop, Apache-2.0; original, not ported)
// Rows: filter, named and regex (proc_text_rows.hpp), and collect: a sequence of updates, each with its settings, what
// the keys asked for, the pids in the order the folder gave them and the files that changed; then btop's list, detail
// view and selection after each update. src/collect/linux_proc.rs replays them. Every case runs in a child process:
// btop keeps the kernel's pids and the dead ones where nothing can reset them.
#include <pwd.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <unistd.h>

#include <algorithm>
#include <bit>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <map>
#include <optional>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"
#include "btop_tools.hpp"
#include "proc_text_rows.hpp"

namespace fs = std::filesystem;

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"proc_reversed", false}, {"proc_per_core", false}, {"proc_tree", false}, {"show_detailed", false},
		{"pause_proc_list", false}, {"keep_dead_proc_usage", false}, {"proc_info_smaps", false}, {"proc_aggregate", false}, {"proc_filter_kernel", false}, {"base_10_sizes", false}};
	std::unordered_map<std::string_view, string> strings {{"proc_sorting", "cpu lazy"}, {"proc_filter", ""}};
	std::unordered_map<std::string_view, int> ints {{"detailed_pid", 0}, {"proc_selected", 0}, {"proc_start", 0}, {"proc_tree_auto_collapse", 0}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu { int width = 100; }
namespace Mem { int width = 20; bool redraw; }
namespace Net { int width = 20; bool redraw; }
namespace Shared { extern fs::path procPath, passwd_path; extern long pageSize, clkTck, coreCount; }
namespace Proc {
	int width = 100, selected_pid, select_max = 7;
	bool redraw;
	extern vector<proc_info> current_procs;
}

// the users that only getpwuid knows
static const vector<std::pair<uid_t, string>> USERS {{89, "ldap one"}, {1003, "carla"}, {4294967291u, "minus"}};
extern "C" struct passwd* __wrap_getpwuid(uid_t uid) {
	static struct passwd entry;
	for (const auto& [id, name] : USERS) if (id == uid) { entry.pw_name = const_cast<char*>(name.c_str()); return &entry; }
	return nullptr;
}

// ---- the files. A text of nothing but REFUSED is a file that is there and cannot be opened
static const string REFUSED = "\1refused";
using World = std::map<string, string>;
static World placed;
static int passwd_time;

/// A text for a row: a backslash and two hex digits for the bytes that separate, and those that do not print
static string esc(const string& text) {
	string out; char b[4];
	for (const unsigned char c : text) {
		if (c > ' ' and c < 127 and string("\\:;|=/").find(c) == string::npos) out += c;
		else { snprintf(b, sizeof b, "\\%02x", c); out += b; }
	}
	return out;
}

/// Make the folder hold <world>, and tell what changed
static vector<string> place(const World& world) {
	vector<string> changed;
	for (const auto& [path, text] : placed)
		if (not world.contains(path)) { fs::remove(Shared::procPath / path); changed.push_back(esc(path) + "=-"); }
	for (const auto& [path, text] : world) {
		if (placed.contains(path) and placed.at(path) == text) continue;
		const fs::path real = Shared::procPath / path;
		fs::create_directories(real.parent_path());
		fs::remove(real);
		std::ofstream(real) << text;
		chmod(real.c_str(), text == REFUSED ? 0 : 0600);
		if (path == "passwd") { const timeval times[2] {{++passwd_time, 0}, {passwd_time, 0}}; utimes(real.c_str(), times); }
		changed.push_back(esc(path) + "=" + (text == REFUSED ? "!" : "+" + esc(text)));
	}
	for (const auto& entry : fs::directory_iterator(Shared::procPath)) if (entry.is_directory() and fs::is_empty(entry.path())) fs::remove(entry.path());
	placed = world;
	return changed;
}

struct Process {
	int pid, ppid = 1; string comm = "sleep", cmdline = string("/bin/sleep\0", 11) + string("9\0", 2), uid = "1000"; char state = 'S';
	int nice = 0, threads = 1; uint64_t user = 0, system = 0, start = 1000, pages = 100;
	std::optional<string> smaps {}, io {};
	std::map<string, std::optional<string>> odd {};  // files that are not what the fields say: another text, or none
};

static vector<Process> table;
static uint64_t uptime_cs, busy;  // hundredths of a second, ticks of all cores
static string passwd, proc_stat;  // proc_stat: instead of the usual
static uint64_t total_kib;

static Process* process(int pid) { for (auto& p : table) if (p.pid == pid) return &p; return nullptr; }

static World world() {
	World w;
	w["uptime"] = fmt::format("{}.{:02} 1234.56\n", uptime_cs / 100, uptime_cs % 100);
	w["meminfo"] = fmt::format("MemTotal:       {} kB\nMemFree:        1 kB\n", total_kib);
	w["stat"] = proc_stat.empty() ? fmt::format("cpu  {} 7 {} 0 5 0 1 0 999 999\ncpu0 1 2 3 4 5 6 7 8 9 10\n", busy, busy / 3) : proc_stat;
	if (not passwd.empty()) w["passwd"] = passwd;
	for (const auto& p : table) {
		const string dir = std::to_string(p.pid) + "/";
		w[dir + "comm"] = p.comm + "\n";
		w[dir + "cmdline"] = p.cmdline;
		w[dir + "status"] = fmt::format("Name:\t{}\nState:\t{} (x)\nPid:\t{}\nUid:\t{}\t{}\t{}\t{}\nGid:\t0\t0\t0\t0\n", p.comm, p.state, p.pid, p.uid, p.uid, p.uid, p.uid);
		w[dir + "stat"] = fmt::format("{} ({}) {} {} 1 1 0 -1 4194304 5 0 0 0 {} {} 0 0 20 {} {} 0 {} 8000000 {} 18446744073709551615 1\n", p.pid, p.comm, p.state, p.pid == 1 ? 0 : p.ppid,
			p.user, p.system, p.nice, p.threads, p.start, p.pages);
		w[dir + "statm"] = fmt::format("{} {} 77 1 0 99 0\n", p.pages * 2 + 5, p.pages + 3);
		if (p.smaps) w[dir + "smaps"] = *p.smaps;
		if (p.io) w[dir + "io"] = *p.io;
		for (const auto& [file, text] : p.odd) { if (text) w[dir + file] = *text; else w.erase(dir + file); }
	}
	return w;
}

struct Update {
	string key = "cpu lazy"; bool reverse = false, per_core = false, no_update = false;
	bool tree = false, pause = false, keep_dead = false, aggregate = false, show_detailed = false, kernel = false, smaps = false; int auto_collapse = 0, detailed_pid = 0;
	int collapse = -1, expand = -1, toggle_children = -1, collapse_all = -1, start = 0, selected = 0, selected_pid = 0;
	string filter = "";
};
static vector<string> in, out;

static void update(const Update& u) {
	Config::strings["proc_sorting"] = u.key; Config::bools["proc_reversed"] = u.reverse; Config::bools["proc_per_core"] = u.per_core;
	Config::bools["proc_tree"] = u.tree; Config::bools["pause_proc_list"] = u.pause; Config::bools["keep_dead_proc_usage"] = u.keep_dead;
	Config::bools["proc_aggregate"] = u.aggregate; Config::bools["show_detailed"] = u.show_detailed; Config::strings["proc_filter"] = u.filter;
	Config::bools["proc_filter_kernel"] = u.kernel; Config::bools["proc_info_smaps"] = u.smaps;
	Config::ints = {{"detailed_pid", u.detailed_pid}, {"proc_selected", u.selected}, {"proc_start", u.start}, {"proc_tree_auto_collapse", u.auto_collapse}};
	Proc::selected_pid = u.selected_pid; Proc::redraw = false;
	if (u.collapse != -1) Proc::collapse = u.collapse;
	if (u.expand != -1) Proc::expand = u.expand;
	if (u.toggle_children != -1) Proc::toggle_children = u.toggle_children;
	if (u.collapse_all != -1) Proc::collapse_all = u.collapse_all;
	const auto changed = place(world());
	vector<string> pids, rows;
	for (const auto& entry : fs::directory_iterator(Shared::procPath)) if (entry.is_directory()) pids.push_back(entry.path().filename());
	string step = fmt::format("{}:{:d}:{:d}:{:d}:{:d}{:d}{:d}{:d}{:d}{:d}{:d}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{};{}", u.key, u.reverse, u.per_core, u.no_update,
		u.tree, u.pause, u.keep_dead, u.aggregate, u.show_detailed, u.kernel, u.smaps, u.auto_collapse, u.detailed_pid, u.collapse, u.expand, u.toggle_children,
		u.collapse_all, u.start, u.selected, u.selected_pid, esc(u.filter), Proc::width, join(pids, ","));
	for (const auto& c : changed) step += ";" + c;
	in.push_back(step);
	for (const auto& p : Proc::collect(u.no_update)) rows.push_back(fmt::format("{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{:d}{:d}", p.pid, esc(p.name), esc(p.cmd), p.threads, esc(p.user), p.mem,
		bits(p.cpu_p), bits(p.cpu_c), static_cast<int>(p.state), p.p_nice, p.ppid, p.cpu_s, p.cpu_t, p.death_time, esc(p.short_cmd),
		p.prefix, p.depth, p.tree_index, p.collapsed, p.filtered));
	const auto& d = Proc::detailed;
	vector<string> cpu, mem;
	for (auto v : d.cpu_percent) cpu.push_back(std::to_string(v));
	for (auto v : d.mem_bytes) mem.push_back(std::to_string(v));
	rows.push_back(fmt::format("{}/{}/{}/{:d}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}", Proc::numpids.load(), Config::ints["proc_start"], Config::ints["proc_selected"], Proc::redraw,
		d.last_pid, d.entry.pid, bits(d.entry.cpu_p), d.entry.mem, d.elapsed, esc(d.parent), d.status, d.io_read, d.io_write, d.memory, d.first_mem, join(cpu, " "), join(mem, " ")));
	out.push_back(join(rows, ";"));
}

static void begin(int cores, long clk = 100, long page = 4096) {
	Shared::coreCount = cores; Shared::clkTck = clk; Shared::pageSize = page;
	Shared::procPath = fs::temp_directory_path() / fmt::format("procs-{}", getpid());
	Shared::passwd_path = Shared::procPath / "passwd";
	fs::remove_all(Shared::procPath); fs::create_directories(Shared::procPath);
	total_kib = 8 << 20; uptime_cs = 90'000'00; busy = 1'000'000;
	passwd = "root:x:0:0:root:/root:/bin/sh\nanna:x:1000:1000::/home/anna:/bin/sh\nsync:x:4:65534::/bin:/bin/sync\n";
}

static void end(const char* name) {
	vector<string> names;
	for (const auto& [uid, user] : USERS) names.push_back(fmt::format("{}:{}", uid, esc(user)));
	printf("collect\t%s\t%ld:%ld:%ld\t%s\t%s\t%s\n", name, Shared::coreCount, Shared::clkTck, Shared::pageSize, join(names, ";").c_str(), join(in, "|").c_str(), join(out, "|").c_str());
	fs::remove_all(Shared::procPath);
}

static void pass(int ms, int percent = 50) {
	uptime_cs += ms / 10;
	busy += ms / 10 * Shared::coreCount * percent / 100;
}

static string strings(std::initializer_list<string> list) { string out; for (const auto& s : list) out += s + '\0'; return out; }
static string smaps(std::initializer_list<uint64_t> kib) {
	string out;
	for (const auto k : kib) out += fmt::format("5581-5582 r--p 00000000 fe:01 1  /usr/lib/libRstudio.so\nSize:  4 kB\nKernelPageSize:  4 kB\nRss:  {} kB\nPss:  1 kB\nReferenced:  4 kB\nVmFlags: rd mr\n", k);
	return out;
}
static string io(uint64_t read, uint64_t written) {
	return fmt::format("rchar: 11\nwchar: 22\nsyscr: 3\nsyscw: 4\nread_bytes: {}\nwrite_bytes: {}\ncancelled_write_bytes: 99\n", read, written);
}

// ---- the cases, each one thing
static void names() {
	begin(4);
	table = {{.pid = 1, .ppid = 0, .comm = "init", .cmdline = strings({"/sbin/init"}), .uid = "0"}, {.pid = 10, .comm = "a b c"}, {.pid = 11, .comm = "x) R 1"}, {.pid = 12, .comm = ""},
		{.pid = 13, .comm = "two\nlines"}, {.pid = 14, .cmdline = ""}, {.pid = 15, .cmdline = "no end"}, {.pid = 16, .cmdline = strings({"", "", "a"})}, {.pid = 17, .cmdline = strings({""})},
		{.pid = 18, .cmdline = strings({string(999, 'q'), "z"})}, {.pid = 19, .cmdline = strings({string(1000, 'q'), "z"})}, {.pid = 20, .cmdline = strings({string(998, 'q'), "zz"})},
		{.pid = 21, .cmdline = strings({"bad \xff byte", "日本"})}, {.pid = 22, .cmdline = strings({string(998, 'q') + "日本"})}, {.pid = 23, .comm = " lead", .cmdline = strings({"tab\there", "new\nline"})},
		{.pid = 24, .comm = "日本"}, {.pid = 25, .comm = "bad\xff"}};
	update({}); pass(2000);
	for (auto& p : table) p.user += p.pid * 3;
	update({}); update({.key = "name", .no_update = true}); update({.key = "command", .no_update = true}); update({.no_update = true, .tree = true});
	end("names");
}

static void owners() {
	begin(4);
	table = {{.pid = 1, .uid = "0"}, {.pid = 2, .uid = "1000"}, {.pid = 3, .uid = "4"}, {.pid = 4, .uid = "89"}, {.pid = 5, .uid = "1003"}, {.pid = 6, .uid = "777"}, {.pid = 7, .uid = "4294967294"},
		{.pid = 8, .uid = "-5"}, {.pid = 9, .uid = " 89"}, {.pid = 10, .uid = "89x"}, {.pid = 11, .uid = "x89"}, {.pid = 12, .uid = ""}, {.pid = 13, .odd = {{"status", "Name:\tx\n"}}}, {.pid = 14, .odd = {{"status", ""}}},
		{.pid = 15, .odd = {{"status", "Name:\tUid:\t5\nUid:\t1000\t4\t4\t4\n"}}}, {.pid = 16, .odd = {{"status", "Uid:\t1000"}}}, {.pid = 17, .odd = {{"status", "Uid:1000\t4\n"}}}};
	update({}); pass(1000);
	passwd += "carl:x:1003:1::/:/bin/sh\n"; table.push_back({.pid = 20, .uid = "1003"}); update({}); pass(1000);  // the known keep their name
	passwd = "root:x:0:0\nroot2:x:0:0\nanna:x:1000:0\n"; table.push_back({.pid = 21, .uid = "1000"}); update({}); pass(1000);  // a uid twice ends the reading
	passwd = "# a comment\nroot:x:0:0\n\nanna:x:1000:0"; table.push_back({.pid = 22, .uid = "1000"}); table.push_back({.pid = 23, .uid = "0"}); update({}); pass(1000);
	passwd = "anna:x:1000"; table.push_back({.pid = 24, .uid = "1000"}); update({}); pass(1000);
	passwd = "\n"; table.push_back({.pid = 25, .uid = "1000"}); table.push_back({.pid = 26, .odd = {{"status", ""}}}); update({});
	end("owners");
	table.clear(); in.clear(); out.clear();
}

static void passwd_refused() {
	begin(4);
	table = {{.pid = 1, .uid = "0"}};
	update({}); passwd = REFUSED; table.push_back({.pid = 2, .uid = "1000"}); update({});
	passwd = "anna:x:1000:0\n"; table.push_back({.pid = 3, .uid = "1000"}); update({});  // not read again after it was refused
	end("passwd refused");
}

static void missing_files() {  // a process that goes while btop reads it
	begin(4);
	int pid = 1;
	for (const char* file : {"comm", "cmdline", "status", "stat"}) for (const bool there : {false, true}) table.push_back({.pid = pid++, .user = 50, .odd = {{file, there ? std::optional(REFUSED) : std::nullopt}}});
	table.push_back({.pid = pid++, .odd = {{"comm", ""}, {"cmdline", ""}, {"status", ""}, {"stat", ""}}});
	update({}); pass(1000);
	for (auto& p : table) { p.odd.clear(); p.user += 40; }
	update({}); pass(1000);
	for (auto& p : table) { p.user += 40; p.odd["stat"] = std::nullopt; }
	update({}); pass(1000);
	for (auto& p : table) p.odd.clear();
	update({}); update({.key = "name", .tree = true});
	end("missing files");
}

static void odd_stats() {
	begin(4);
	const vector<string> texts {"5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1 0 1000 8000000 100", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1 0 1000 8000000", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1 0 1000 8000000 ",
		"5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1", "5 (x) S 1", "5 (x) S", "5 (x)", "5 (x) ", "5", "5 (x)  S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1 0 1000 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0  10 20 0 0 20 0 1 0 1000 8000000 100 1",
		"5 (x) S q 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 0 1 0 1000 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 q 20 0 0 20 0 1 0 1000 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 q 0 0 20 0 1 0 1000 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 q 1 0 1000 8000000 100 1",
		"5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 q 0 1000 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 q 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 0 8000000 100 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 q 1",
		"5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 99999999 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 2097152 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 2097151 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 0000000100 1",
		"5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 -5 9 0 1000 8000000 -1 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 -10 20 0 0 20 -5 9 0 1000 8000000 5 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 99999999999999999999 20 0 0 20 -5 9 0 1000 8000000 5 1", "5 (x) S 1 1 1 0 -1 4194304 5 0 0 0 10x 20 0 0 20 -5 9 0 99999999999 8000000 5x 1",
		"5 (x) Sleeping 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 99999999999999999999 9 0 1000 8000000 5 1", "5 (x) S 0 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 +5 9 0 1000 8000000 5 1", "5\n(x)\nS 1 1 1 0 -1 4194304 5 0 0 0 10 20 0 0 20 5 9 0 1000 8000000 5 1"};
	int pid = 10;
	for (const auto& t : texts) table.push_back({.pid = pid++, .odd = {{"stat", t}}});
	for (const char* t : {"", "7", "7 ", "7 q", "7 50", "7  50 1", "7 99999999999999999999 1", "7 -5 1"}) table.push_back({.pid = pid++, .pages = 2097152, .odd = {{"statm", t}}});
	table.push_back({.pid = pid++, .pages = 2097152, .odd = {{"statm", std::nullopt}}});
	update({}); pass(1000); update({}); pass(1000);
	for (auto& p : table) { p.odd.clear(); p.user += p.pid * 2; }
	update({}); pass(1000);
	for (size_t i = 0; i < texts.size(); i++) table[i].odd = {{"stat", texts[i]}};
	update({}); update({.tree = true});
	end("odd stats");
}

static void clocks() {
	begin(8, 100, 16384);
	for (int i = 1; i < 9; i++) table.push_back({.pid = i, .user = i * 1000ull, .start = 8'999'000ull + i * 300});
	update({.key = "cpu direct"});
	for (int i = 0; i < 8; i += 2) table[i].user += 100;
	update({.key = "cpu direct"}); update({.key = "cpu direct", .per_core = true}); pass(2000);  // no ticks between two updates: divided by 1
	for (auto& p : table) p.user += p.pid * 30;
	update({.key = "cpu direct", .per_core = true}); pass(2000);
	for (auto& p : table) p.user += p.pid * 30;
	update({.key = "cpu direct"}); pass(2000);
	table[3].user = 5; busy -= 50000; update({.key = "cpu direct"}); pass(2000);  // times that fall
	for (const char* text : {"cpu 1 2 3", "cpu\n", "cpu 5 x 7 8\n", "cpu  10 20 30 40 50 60 70 80 90 100\n", "", "none"}) {
		proc_stat = text; for (auto& p : table) p.user += 50;
		update({.key = "cpu direct"}); uptime_cs += 200;
	}
	end("clocks");
}

static void smallest_memory() {  // the digits of the memory decide whether a number of pages can be right
	begin(2);
	total_kib = 999; table = {{.pid = 1, .pages = 99}, {.pid = 2, .pages = 100}, {.pid = 3, .pages = 999}, {.pid = 4, .pages = 1000}, {.pid = 5, .pages = 249}, {.pid = 6, .pages = 250}};
	update({.key = "memory"}); total_kib = 1000; update({.key = "memory"});
	end("smallest memory");
}

static void kernel_threads() {
	begin(4);
	table = {{.pid = 1, .ppid = 0}, {.pid = 2, .ppid = 0, .comm = "kthreadd", .cmdline = "", .uid = "0", .pages = 0}, {.pid = 3, .ppid = 2, .comm = "rcu_gp", .cmdline = "", .uid = "0"}, {.pid = 4, .ppid = 2, .comm = "kworker/0:0H", .cmdline = "", .uid = "0"}, {.pid = 50}, {.pid = 51, .ppid = 50}};
	update({}); pass(1000); update({.kernel = true}); pass(1000);
	table.push_back({.pid = 60, .ppid = 2, .comm = "late", .cmdline = "", .uid = "0"}); update({.kernel = true}); pass(1000); update({.kernel = true}); pass(1000);
	update({.tree = true, .kernel = true}); pass(1000); update({.tree = true}); pass(1000); update({.pause = true, .kernel = true}); pass(1000); update({.pause = true, .kernel = true}); pass(1000); update({.kernel = true}); pass(1000);
	table[3].ppid = 1; table[3].comm = "reused"; update({.kernel = true}); pass(1000); update({}); pass(1000); update({.kernel = true});
	end("kernel threads");
}

static void kernel_cache() {  // it is emptied at every 256th update, and a pid that is no kernel thread any more comes back
	begin(4);
	table = {{.pid = 1, .ppid = 0}, {.pid = 2, .ppid = 0}, {.pid = 3, .ppid = 2}};
	for (int i = 1; i < 260; i++) {
		if (i == 5) table[2].ppid = 1;
		update({.kernel = true});
	}
	end("kernel cache");
}

static void paused() {
	begin(4);
	for (int i = 1; i < 8; i++) table.push_back({.pid = i, .ppid = i / 2, .user = i * 500ull, .start = i * 1'000'00ull});
	update({}); pass(1000);
	for (auto& p : table) p.user += p.pid * 9;
	update({}); pass(1000);
	table.erase(table.begin() + 2); update({.pause = true}); pass(5000); update({.pause = true}); pass(1000);
	table.insert(table.begin() + 2, {.pid = 3, .comm = "again"}); table.push_back({.pid = 9}); update({.pause = true}); pass(1000);  // a dead one that came back, and a new one
	table.erase(table.begin() + 1); update({.pause = true, .keep_dead = true}); pass(1000); update({.pause = true, .keep_dead = true, .show_detailed = true, .detailed_pid = 2}); pass(1000);
	update({.no_update = true, .pause = true, .keep_dead = true, .show_detailed = true, .detailed_pid = 3}); update({.tree = true, .pause = true}); pass(1000); update({.show_detailed = true, .detailed_pid = 3}); pass(1000); update({});
	end("paused");
}

static void details() {
	begin(4);
	const string exact = smaps({400}), more = smaps({4, 0, 16384});
	table = {{.pid = 1, .ppid = 0, .comm = "init"}, {.pid = 5, .user = 100, .smaps = more, .io = io(123456, 7)}, {.pid = 6, .smaps = exact, .io = REFUSED}, {.pid = 7, .smaps = REFUSED, .io = "read_bytes: q\nwrite_bytes: 5\n"},
		{.pid = 8, .smaps = "", .io = "read_bytes: 99999999999\n"}, {.pid = 9, .smaps = "Rss: q kB\n", .io = ""}, {.pid = 10, .smaps = "Rs", .io = "write_bytes: 5\nread_bytes: 6\n"}, {.pid = 11, .pages = 0, .smaps = "Rss: 0 kB\n", .io = "read_bytes: 1\nwrite_bytes: 99999999999999999999\n"}, {.pid = 12, .ppid = 99, .state = 'Z', .smaps = "R\nRss: 12 kB\nRss: 5"}};
	update({});
	for (const bool smaps : {false, true}) for (int pid = 5; pid < 13; pid++) for (int turn = 0; turn < 2; turn++) {
		pass(1000); if (auto* p = process(pid)) p->user += 90;
		update({.per_core = pid % 2 == 0, .show_detailed = true, .smaps = smaps, .detailed_pid = pid});
	}
	update({.show_detailed = true, .smaps = true, .detailed_pid = 6}); pass(1000);  // equal once: not read again, also when it changes or the setting does
	process(6)->smaps = more; process(6)->pages = 9000; update({.show_detailed = true, .smaps = true, .detailed_pid = 6}); pass(1000); update({.show_detailed = true, .detailed_pid = 6}); pass(1000);
	update({.no_update = true, .show_detailed = true, .detailed_pid = 5}); pass(1000); update({.no_update = true, .show_detailed = true, .detailed_pid = 5}); pass(1000);
	process(5)->smaps.reset(); process(5)->io.reset(); process(5)->pages = 200000; update({.show_detailed = true, .smaps = true, .detailed_pid = 5}); pass(1000);
	process(5)->odd["stat"] = std::nullopt; update({.show_detailed = true, .detailed_pid = 5}); update({.show_detailed = true, .detailed_pid = 5}); process(5)->odd.clear(); pass(1000); update({.show_detailed = true, .detailed_pid = 5});
	std::erase_if(table, [](const auto& p) { return p.pid == 5; }); pass(1000); update({.show_detailed = true, .detailed_pid = 5});
	Proc::width = 5;
	for (const char state : string("RSDZTtXxKWPIq")) { pass(1000); process(6)->state = state; update({.show_detailed = true, .detailed_pid = 6}); }
	for (const uint64_t start : {0ull, 1ull, 8'000'000ull, 9'500'000ull}) { pass(1000); table.push_back({.pid = 100 + static_cast<int>(start % 97), .start = start}); update({.show_detailed = true, .detailed_pid = table.back().pid}); }
	uptime_cs = 900 * 24 * 360000ull; update({.show_detailed = true, .detailed_pid = 6}); uptime_cs += 50; update({.show_detailed = true, .detailed_pid = 6});
	end("details");
}

// ---- and at random
static Process fresh(int pid) {
	static const vector<string> comms {"sleep", "bash", "Web Content", "a) b (c", "kworker/1:2", "日本", "x"};
	static const vector<string> lines {strings({"/bin/sleep", "9"}), strings({"-bash"}), "", strings({"/usr/lib/firefox/firefox", "-contentproc", "a b"}), strings({"python3", "x.py"}), "title: worker"};
	return {.pid = pid, .ppid = one_in(3) ? 2 : rnd(20), .comm = pick(comms), .cmdline = pick(lines), .uid = vector<string> {"0", "1000", "1000", "1003", "777"}[rnd(5)], .state = "RSSSDZT"[rnd(7)],
		.nice = one_in(4) ? rnd(41) - 20 : 0, .threads = 1 + rnd(40), .user = one_in(4) ? 0ull : rnd(1 << 20), .system = one_in(4) ? 0ull : rnd(1 << 16), .start = uptime_cs - std::min<uint64_t>(uptime_cs, rnd(1 << 23)),
		.pages = one_in(5) ? 0ull : rnd(400000)};
}

static const vector<string> FILTERS {"", "", "", "1", "bash", "ANNA", "sleep", "-c", "!", "!^/bin", "!root|anna", "!.*bash.*", "![", "!1$", "!()", "no such"};

static void random_case(int n) {
	const int cores = vector<int> {1, 2, 4, 18}[rnd(4)], most = 2 + rnd(n % 4 == 0 ? 40 : 14);
	const int hz = one_in(5) ? 250 : 100, page = one_in(3) ? 16384 : 4096;  // not as arguments: compilers differ in their order
	begin(cores, hz, page);
	Update u {.key = pick(Proc::sort_vector), .reverse = one_in(3), .per_core = one_in(2), .tree = one_in(2), .keep_dead = one_in(2), .aggregate = one_in(3), .kernel = one_in(4), .smaps = one_in(2), .auto_collapse = one_in(3) ? 1 + rnd(3) : 0};
	if (one_in(3)) u.filter = pick(FILTERS);
	for (int s = 0, steps = 5 + rnd(8); s < steps; s++) {
		if (s > 0 and one_in(2)) {
			if (one_in(3)) u.key = pick(Proc::sort_vector);
			if (one_in(4)) u.reverse = not u.reverse;
			if (one_in(4)) u.tree = not u.tree;
			if (one_in(3)) u.pause = not u.pause;
			if (one_in(3)) u.filter = pick(FILTERS);
			if (one_in(5)) u.kernel = not u.kernel;
			if (one_in(6)) u.aggregate = not u.aggregate;
			if (one_in(6)) u.per_core = not u.per_core;
			if (one_in(6)) u.auto_collapse = rnd(4);
		}
		u.no_update = s > 0 and one_in(3);
		const auto pid = [] { return one_in(3) or table.empty() ? 1 + rnd(60) : table[rnd(table.size())].pid; };
		std::erase_if(table, [](const auto& p) { return p.pid > 2 and one_in(7); });
		if (table.empty()) table = {fresh(1), fresh(2)}, table[0].ppid = table[1].ppid = 0;
		while (static_cast<int>(table.size()) < most and not one_in(s == 0 ? 40 : 4)) {
			const int next = 3 + rnd(3 * most);
			if (process(next) == nullptr) table.push_back(fresh(next));
		}
		for (auto& p : table) {
			if (one_in(15)) p.odd[vector<string> {"comm", "cmdline", "status", "stat"}[rnd(4)]] = std::nullopt;
			else p.odd.clear();
			if (s == 0) break;
			if (not one_in(4)) { p.user += rnd(200); p.system += rnd(20); }
			if (one_in(4)) { p.pages = rnd(400000); p.threads = 1 + rnd(40); }
			if (one_in(8)) p.state = "RSDZT"[rnd(5)];
			if (p.pid > 2 and one_in(20)) p.ppid = pid();
			if (one_in(5)) p.smaps = smaps({static_cast<uint64_t>(rnd(99999)), p.pages});
			if (one_in(5)) { const auto read = rnd(1 << 22) * 99ull; p.io = io(read, rnd(1 << 22)); }
		}
		u.collapse = u.expand = u.toggle_children = u.collapse_all = -1;
		switch (rnd(9)) {
			case 0: u.collapse = pid(); break;
			case 1: u.expand = pid(); break;
			case 2: u.collapse = u.expand = pid(); break;
			case 3: u.toggle_children = pid(); break;
			case 4: u.collapse_all = 1; break;
			case 5: u.collapse = pid(); u.expand = pid(); break;
		}
		// btop looks for the selected process, and for a new one of the detail view, without asking whether they are there
		const auto listed = [](int pid) { return std::ranges::any_of(Proc::current_procs, [&](const auto& p) { return static_cast<int>(p.pid) == pid; }); };
		u.selected = 0; u.selected_pid = pid(); u.start = rnd(6);
		const auto* chosen = process(u.selected_pid);
		if (chosen != nullptr and listed(u.selected_pid) and not u.kernel) u.selected = rnd(4);
		if (one_in(4)) { u.show_detailed = not one_in(4); u.detailed_pid = pid(); }
		if (u.no_update and not listed(u.detailed_pid)) u.detailed_pid = Proc::detailed.last_pid;
		// a kernel's thread in the detail view when the filter for them comes on: btop reads past the end of its list
		if (const auto* p = process(u.detailed_pid); u.kernel and p != nullptr and p->ppid == 2) u.show_detailed = false;
		update(u);
		if (not one_in(8)) { const auto time = 200 + 10 * rnd(400); pass(time, rnd(100)); }
	}
	end("random");
}

int main() {
	if (geteuid() == 0 and (setgid(65534) != 0 or setuid(65534) != 0)) return perror("setuid"), 2;  // root may read everything
	const vector<void (*)()> cases {names, owners, passwd_refused, missing_files, odd_stats, clocks, smallest_memory, kernel_threads, kernel_cache, paused, details};
	for (int n = 0; n < static_cast<int>(cases.size()) + 60; n++) {
		fflush(stdout);
		const pid_t child = fork();
		if (child == 0) {
			state = 20261225 + n * 7919;
			if (n < static_cast<int>(cases.size())) cases[n](); else random_case(n);
			fflush(stdout);
			_exit(0);
		}
		int status = 0;
		if (child < 0 or waitpid(child, &status, 0) != child or status != 0) return fprintf(stderr, "case %d failed: %d\n", n, status), 1;
	}
	filters();
	regexes();
}
