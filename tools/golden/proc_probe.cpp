// Records what btop v1.4.8's own Proc::proc_sorter and macOS Proc::collect make of scripted processes, as
// tests/golden/proc.tsv. Linked by build.sh against btop's unmodified osx/btop_collect.cpp and btop_shared.cpp. The
// fakes below replace the system calls and the clock (rtop, Apache-2.0; original, not ported).
// Rows: kinfo and task (the kernel's structs as bytes, and the fields btop reads), sort (a list, and its order by
// every key), program (a path and a KERN_PROCARGS2 buffer, and the name and command line), filter (some processes, a
// filter, and which of them it matches), collect (a sequence of updates with their settings and what keys asked for, and
// btop's list, detail view and selection after each one).
#include <libproc.h>
#include <mach/mach.h>
#include <pwd.h>
#include <sys/resource.h>
#include <sys/sysctl.h>
#include <sys/time.h>

#include <bit>
#include <cerrno>
#include <chrono>
#include <cstdio>
#include <cstring>
#include <limits>
#include <optional>
#include <regex>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

#include "proc_text_rows.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"proc_reversed", false}, {"proc_per_core", false}, {"proc_tree", false},
		{"show_detailed", false}, {"pause_proc_list", false}, {"keep_dead_proc_usage", false}, {"proc_info_smaps", false}, {"proc_aggregate", false},
		{"base_10_sizes", false}};
	std::unordered_map<std::string_view, string> strings {{"proc_sorting", "cpu lazy"}, {"proc_filter", ""}};
	std::unordered_map<std::string_view, int> ints {{"detailed_pid", 0}, {"proc_selected", 0}, {"proc_start", 0}, {"proc_tree_auto_collapse", 0}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Shared { extern long clkTck, arg_max; extern double machTck; extern uint64_t totalMem; }
namespace Proc {
	int width, selected_pid, select_max;
	bool redraw;
	extern vector<proc_info> current_procs;
	extern string current_filter;
	extern bool is_tree_mode;
	extern string current_sort;
	extern bool current_rev;
	extern uint64_t old_cputimes;
}

struct Program { std::optional<string> path, args; };
struct Process {
	int pid, ppid; uint32_t uid, ruid; int nice, stat; long sec; int usec, program;
	int threads; uint64_t mem, user, system;
};
enum List { LIST_OK, NO_SIZE, NO_LIST };

static vector<Program> programs;
static vector<Process> table;
static vector<array<uint32_t, 4>> ticks;  // user, nice, system, idle for each core
static int list_mode;
static uint64_t now_us;
static const uint32_t ME = 501;
static const vector<std::pair<uint32_t, string>> users {{0, "root"}, {501, "anna"}, {89, "_spotlight"}, {4294967294u, "nobody"}};

static const Process* process(int pid) { for (const auto& p : table) if (p.pid == pid) return &p; return nullptr; }
// macOS refuses the task of a process when neither of its owners is ours; a zombie has none
static bool refused(const Process& p) { return p.uid != ME and p.ruid != ME; }

static kinfo_proc kinfo(const Process& p, int garbage = 0) {
	kinfo_proc k;
	memset(&k, garbage, sizeof k);
	k.kp_proc.p_starttime.tv_sec = p.sec; k.kp_proc.p_starttime.tv_usec = p.usec;
	k.kp_proc.p_stat = p.stat; k.kp_proc.p_pid = p.pid; k.kp_proc.p_nice = p.nice;
	k.kp_eproc.e_ppid = p.ppid; k.kp_eproc.e_ucred.cr_uid = p.uid; k.kp_eproc.e_pcred.p_ruid = p.ruid;
	return k;
}

_LIBCPP_BEGIN_NAMESPACE_STD
namespace chrono { system_clock::time_point system_clock::now() noexcept { return time_point(microseconds(now_us)); } }
_LIBCPP_END_NAMESPACE_STD

extern "C" {
int sysctl(int* mib, u_int, void* old, size_t* size, void*, size_t) {
	if (mib[1] == KERN_PROCARGS2) {
		const auto* p = process(mib[2]);
		if (p == nullptr or p->program < 0 or not programs[p->program].args) { errno = EINVAL; return -1; }
		const auto& args = *programs[p->program].args;
		if (args.size() > *size) abort();
		memcpy(old, args.data(), *size = args.size());
		return 0;
	}
	const size_t need = table.size() * sizeof(kinfo_proc);
	// after a failed size btop's buffer has no room, and a real list is never empty: the second call fails too
	if (list_mode == NO_SIZE or (list_mode == NO_LIST and old != nullptr)) { errno = ENOMEM; return -1; }
	if (old == nullptr) { *size = need; return 0; }
	if (*size < need) { errno = ENOMEM; return -1; }
	for (size_t i = 0; i < table.size(); i++) static_cast<kinfo_proc*>(old)[i] = kinfo(table[i]);
	*size = need;
	return 0;
}
int proc_pidinfo(int pid, int, uint64_t, void* buffer, int size) {
	const auto* p = process(pid);
	if (p == nullptr or p->stat == SZOMB) { errno = ESRCH; return 0; }
	if (refused(*p)) { errno = EPERM; return 0; }
	proc_taskinfo info {};
	info.pti_threadnum = p->threads; info.pti_resident_size = p->mem;
	info.pti_total_user = p->user; info.pti_total_system = p->system;
	memcpy(buffer, &info, sizeof info);
	return size;
}
int proc_pid_rusage(int pid, int, rusage_info_t* buffer) {
	const auto* p = process(pid);
	if (p == nullptr or p->stat == SZOMB or refused(*p)) return -1;
	auto& usage = *reinterpret_cast<rusage_info_current*>(buffer);
	usage = {};
	usage.ri_diskio_bytesread = pid * 1234567ull; usage.ri_diskio_byteswritten = pid * 7ull;
	return 0;
}
int gettimeofday(struct timeval* tv, void*) { tv->tv_sec = now_us / 1000000; tv->tv_usec = now_us % 1000000; return 0; }
int proc_pidpath(int pid, void* buffer, uint32_t) {
	const auto* p = process(pid);
	if (p == nullptr or p->program < 0 or not programs[p->program].path) { errno = ESRCH; return 0; }
	const auto& path = *programs[p->program].path;
	memcpy(buffer, path.c_str(), path.size() + 1);
	return path.size();
}
struct passwd* getpwuid(uid_t uid) {
	static struct passwd entry;
	for (const auto& [id, name] : users) if (id == uid) { entry.pw_name = const_cast<char*>(name.c_str()); return &entry; }
	return nullptr;
}
kern_return_t host_processor_info(host_t, processor_flavor_t, natural_t* count, processor_info_array_t* info, mach_msg_type_number_t* size) {
	vm_address_t at = 0;
	*count = ticks.size();
	*size = ticks.size() * CPU_STATE_MAX;
	vm_allocate(mach_task_self(), &at, *size * sizeof(integer_t), VM_FLAGS_ANYWHERE);
	auto* load = reinterpret_cast<processor_cpu_load_info_t>(at);
	for (size_t i = 0; i < ticks.size(); i++) {
		load[i].cpu_ticks[CPU_STATE_USER] = ticks[i][0];
		load[i].cpu_ticks[CPU_STATE_NICE] = ticks[i][1];
		load[i].cpu_ticks[CPU_STATE_SYSTEM] = ticks[i][2];
		load[i].cpu_ticks[CPU_STATE_IDLE] = ticks[i][3];
	}
	*info = reinterpret_cast<processor_info_array_t>(at);
	return KERN_SUCCESS;
}
}

static string maybe(const std::optional<string>& bytes) { return bytes ? hex(*bytes) : "-"; }

//* A KERN_PROCARGS2 buffer: argc, the path and <zeros> after it, then the strings, each with a zero unless <open>
static string args(int argc, const string& path, int zeros, const vector<string>& strings, bool open = false) {
	string out(reinterpret_cast<const char*>(&argc), sizeof argc);
	out += path + string(zeros, '\0');
	for (const auto& s : strings) out += s + '\0';
	if (open) out.pop_back();
	return out;
}

static void reset() {
	Proc::is_tree_mode = false; Proc::current_filter = ""; Proc::detailed = {}; Proc::numpids = 0; Proc::redraw = false; Proc::width = 100; Proc::select_max = 7;
	Proc::collapse = Proc::expand = Proc::toggle_children = Proc::collapse_all = -1;
	// an unpaused collect of nothing also forgets which processes died
	Config::bools["pause_proc_list"] = Config::bools["proc_tree"] = Config::bools["show_detailed"] = false; Config::strings["proc_filter"] = "";
	Config::ints["proc_selected"] = Config::ints["proc_start"] = 0;
	const auto keep = table; const int mode = list_mode; table = {{0, 0, 0, 0, 0, 1, 0, 0, -1, 0, 0, 0, 0}}; list_mode = LIST_OK;
	Proc::collect(); table = keep; list_mode = mode; Proc::numpids = 0;
	Proc::current_procs.clear(); Proc::current_sort = ""; Proc::current_rev = false; Proc::old_cputimes = 0; }

// ---- the fields btop reads of the kernel's structs, among random bytes
static void structs() {
	for (int n = 0; n < 12; n++) {
		Process p {rnd(99999), rnd(99999), static_cast<uint32_t>(rnd(9999999)) * 429, static_cast<uint32_t>(rnd(9999999)) * 429, rnd(41) - 20, 1 + rnd(5),
			rnd(9999999) * 1000L, rnd(1000000), 0, rnd(5000), 0, 0, 0};
		p.mem = rnd(9999999) * 65521ull * 977; p.user = rnd(9999999) * 7919ull * 104729; p.system = rnd(9999999) * 6841ull * 1299709;
		auto k = kinfo(p, 1 + rnd(255));
		printf("kinfo\t%s\t%ld:%d:%d:%d:%d:%u:%u:%d\n", hex(std::string_view(reinterpret_cast<char*>(&k), sizeof k)).c_str(),
			p.sec, p.usec, p.stat, p.pid, p.nice, p.uid, p.ruid, p.ppid);
		proc_taskinfo info;
		memset(&info, 1 + rnd(255), sizeof info);
		info.pti_threadnum = p.threads; info.pti_resident_size = p.mem; info.pti_total_user = p.user; info.pti_total_system = p.system;
		printf("task\t%s\t%d:%llu:%llu:%llu\n", hex(std::string_view(reinterpret_cast<char*>(&info), sizeof info)).c_str(), p.threads, p.mem, p.user, p.system);
	}
}

// ---- the order of a list by every key, "program" and "arguments" being what btop.conf calls two of them. cpu_t is the place before
static void sorted(vector<Proc::proc_info> list) {
	vector<string> keys = Proc::sort_vector, in, orders;
	keys.insert(keys.end(), {"program", "arguments", ""});
	for (size_t i = 0; auto& p : list) {
		p.cpu_t = i++;
		in.push_back(fmt::format("{}:{}:{}:{}:{}:{}:{}:{}", p.pid, p.name, p.cmd, p.threads, p.user, p.mem, bits(p.cpu_p), bits(p.cpu_c)));
	}
	for (const auto& key : keys) for (bool reverse : {false, true}) {
		auto procs = list;
		Proc::proc_sorter(procs, key, reverse);
		vector<string> order;
		for (const auto& p : procs) order.push_back(std::to_string(p.cpu_t));
		orders.push_back(join(order, " "));
	}
	printf("sort\t%s\t%s\t%s\n", join(keys, ";").c_str(), join(in, ";").c_str(), join(orders, ";").c_str());
}

static void sorts() {
	const vector<string> names {"zsh", "Zed", "a", "", "aa", "Über", "node", "node 2", "_x", "~", "日本"};
	for (int n = 0; n < 110; n++) {
		// few different values, so many ties; <mode> sets how busy: idle, around the limits 10 and 30, most over them, no ticks passed
		const int size = n < 10 ? n : rnd(n % 3 ? 14 : 60), mode = n % 5;
		vector<Proc::proc_info> list(size);
		for (auto& p : list) {
			p.pid = 1 + rnd(20); p.name = pick(names); p.cmd = one_in(2) ? p.name : pick(names) + " " + pick(names);
			p.threads = rnd(4); p.user = pick(users).second; p.mem = rnd(5) * (one_in(3) ? 5000000000ull : 4096);
			p.cpu_c = mode == 3 ? size - (&p - list.data()) : rnd(6) / 3.0;
			p.cpu_p = mode == 0 ? rnd(4) : mode == 4 ? (one_in(3) ? 1000.0 : std::numeric_limits<double>::quiet_NaN()) : mode == 1 ? vector<double> {0, 9.9, 10, 10.1, 29.9, 30, 30.1, 31}[rnd(8)]
				: one_in(4) ? rnd(100) / 10.0 : rnd(900) / 10.0;
		}
		sorted(list);
	}
}

// ---- a path and the arguments to a name and a command line
static void program(const std::optional<string>& path, const std::optional<string>& buffer) {
	reset();
	programs = {{path, buffer}};
	table = {{7, 1, ME, ME, 0, SRUN, 1000, 1, 0, 1, 1, 1, 1}};
	const auto& p = Proc::collect().at(0);
	printf("program\t%s\t%s\t%s:%s\n", maybe(path).c_str(), maybe(buffer).c_str(), hex(p.name).c_str(), hex(p.cmd).c_str());
}

static void command_lines() {
	const string path = "/usr/bin/env", a500(500, 'a');
	for (const char* p : {"/bin/ls", "ls", "/bin/", "/", "/Applications/A B.app/Contents/MacOS/A B", "/opt/über/日本", "a//b"}) { program(p, {}); program(p, args(1, p, 1, {"x"})); }
	program({}, {}); program({}, args(2, path, 3, {"a", "b"})); program({}, args(0, path, 3, {"a", "b"}));
	for (int argc : {-5, 0, 1, 2, 3, 4, 5, 9}) for (bool open : {false, true}) program(path, args(argc, path, 4, {"one", "two", "three", "HOME=/"}, open));
	for (int size = 0; size < 6; size++) program(path, args(1, path, 0, {}).substr(0, size));  // no zero after the path
	program(path, args(1, path, 0, {})); program(path, args(1, path, 1, {})); program(path, args(1, path, 9, {})); program(path, args(3, "", 9, {"a", "b"}));
	program(path, args(3, "", 0, {"a", "b", "c"})); program(path, args(1, "", 0, {}));
	program(path, args(3, path, 1, {"", "", "a"})); program(path, args(4, path, 1, {"a", "", "", "b"})); program(path, args(2, path, 1, {"a", ""})); program(path, args(2, path, 1, {" ", " "}));
	program(path, args(2, path, 1, {"a\tb\nc", "\x1b[31m"})); program(path, args(2, path, 1, {"a\xff" "b", "\xe6\x97"})); program("/bin/a\xff", args(0, path, 1, {}));
	for (int extra = 495; extra < 504; extra++) program(path, args(3, path, 1, {a500, string(extra, 'b'), "cc"}));  // around 1000 bytes
	program(path, args(1, path, 1, {string(3000, 'x')})); program(path, args(2, path, 1, {string(1000, 'x'), "y"}, true)); program("/" + string(1500, 'n'), {});
	program(path, args(2, path, 1, {string(998, 'x'), "日本"})); program(path, args(2, path, 1, {string(997, 'x'), "日本"})); program(path, args(2, path, 1, {string(996, 'x'), "日本"}));
	program(path, args(800, path, 2, vector<string>(800, "z"))); program(path, args(1200, path, 2, vector<string>(30, a500.substr(0, 40)), true));
	for (int n = 0; n < 60; n++) {  // random strings of a few letters and zeros
		string noise(4 + rnd(24), 'q');
		for (auto& c : noise) c = "ab /\0\0"[rnd(6)];
		const int argc = rnd(6);
		memcpy(noise.data(), &argc, sizeof argc);
		program(path, noise);
	}
}

// ---- updates one after the other. The script changes <table> between them
struct Update {
	string key; bool reverse, per_core, no_update; int list;
	bool tree = false, pause = false, keep_dead = false, aggregate = false, show_detailed = false; int auto_collapse = 0, detailed_pid = 0;
	int collapse = -1, expand = -1, toggle_children = -1, collapse_all = -1, start = 0, selected = 0, selected_pid = 0;
	string filter = "";
};
static vector<string> in, out;

static void begin(int cores, long mach, long clk) {
	reset(); in.clear(); out.clear();
	Shared::coreCount = cores; Shared::machTck = mach; Shared::clkTck = clk;
	ticks.assign(cores, {});
	for (auto& core : ticks) for (auto& t : core) t = rnd(9999999);
	now_us = 1'766'000'000'000'000ull; table.clear();
	programs.clear();
	for (const char* path : {"/sbin/launchd", "/usr/libexec/logd", "/Applications/A B.app/Contents/MacOS/A B", "/bin/zsh", "/opt/homebrew/bin/node"})
		programs.push_back({path, args(2, path, 3, {path, one_in(2) ? "-l" : "--type=x", "HOME=/"})});
	programs.push_back({"/bin/zsh", {}}); programs.push_back({{}, args(1, "/bin/x", 1, {"-x"})}); programs.push_back({"/bin/zsh", args(1, "/bin/zsh", 1, {"-zsh"})});
}

static void update(const Update& u) {
	Config::strings["proc_sorting"] = u.key; Config::bools["proc_reversed"] = u.reverse; Config::bools["proc_per_core"] = u.per_core;
	Config::bools["proc_tree"] = u.tree; Config::bools["pause_proc_list"] = u.pause; Config::bools["keep_dead_proc_usage"] = u.keep_dead;
	Config::bools["proc_aggregate"] = u.aggregate; Config::bools["show_detailed"] = u.show_detailed; Config::strings["proc_filter"] = u.filter;
	Config::ints = {{"detailed_pid", u.detailed_pid}, {"proc_selected", u.selected}, {"proc_start", u.start}, {"proc_tree_auto_collapse", u.auto_collapse}};
	Proc::selected_pid = u.selected_pid; Proc::redraw = false;
	if (u.collapse != -1) Proc::collapse = u.collapse;
	if (u.expand != -1) Proc::expand = u.expand;
	if (u.toggle_children != -1) Proc::toggle_children = u.toggle_children;
	if (u.collapse_all != -1) Proc::collapse_all = u.collapse_all;
	list_mode = u.list;
	vector<string> step, cores, rows;
	for (const auto& c : ticks) cores.push_back(fmt::format("{},{},{},{}", c[0], c[1], c[2], c[3]));
	step.push_back(fmt::format("{}:{:d}:{:d}:{:d}:{:d}:{}:{}:{:d}{:d}{:d}{:d}{:d}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}", u.key, u.reverse, u.per_core, u.no_update, u.list == LIST_OK,
		now_us, join(cores, "/"), u.tree, u.pause, u.keep_dead, u.aggregate, u.show_detailed, u.auto_collapse, u.detailed_pid, u.collapse, u.expand, u.toggle_children,
		u.collapse_all, u.start, u.selected, u.selected_pid, hex(u.filter)));
	for (const auto& p : table) step.push_back(fmt::format("{}:{}:{}:{}:{}:{}:{}:{}:{}:{}", p.pid, p.ppid, p.uid, p.ruid, p.nice, p.stat, p.sec, p.usec, p.program,
		p.stat == SZOMB ? "gone" : refused(p) ? "refused" : fmt::format("{}/{}/{}/{}", p.threads, p.mem, p.user, p.system)));
	in.push_back(join(step, ";"));
	for (const auto& p : Proc::collect(u.no_update)) rows.push_back(fmt::format("{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{:d}{:d}", p.pid, p.name, p.cmd, p.threads, p.user, p.mem,
		bits(p.cpu_p), bits(p.cpu_c), static_cast<int>(p.state), p.p_nice, p.ppid, p.cpu_s, p.cpu_t, p.death_time, p.short_cmd,
		p.prefix, p.depth, p.tree_index, p.collapsed, p.filtered));
	const auto& d = Proc::detailed;
	vector<string> cpu, mem;
	for (auto v : d.cpu_percent) cpu.push_back(std::to_string(v));
	for (auto v : d.mem_bytes) mem.push_back(std::to_string(v));
	rows.push_back(fmt::format("{}/{}/{}/{:d}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}", Proc::numpids.load(), Config::ints["proc_start"], Config::ints["proc_selected"], Proc::redraw,
		d.last_pid, d.entry.pid, bits(d.entry.cpu_p), d.entry.mem, d.elapsed, d.parent, d.status, d.io_read, d.io_write, d.memory, d.first_mem, join(cpu, " "), join(mem, " ")));
	out.push_back(join(rows, ";"));
}

static void end(const char* name) {
	vector<string> progs, names;
	for (const auto& p : programs) progs.push_back(maybe(p.path) + ":" + maybe(p.args));
	for (const auto& [uid, user] : users) names.push_back(fmt::format("{}:{}", uid, user));
	printf("collect\t%s\t%ld:%ld:%ld\t%s\t%s\t%s\t%s\n", name, Shared::coreCount, static_cast<long>(Shared::machTck), Shared::clkTck,
		join(names, ";").c_str(), join(progs, ";").c_str(), join(in, "|").c_str(), join(out, "|").c_str());
}

static void pass(int ms, int busy = 50) {  // time passes for the clock and the cores
	now_us += ms * 1000ull;
	for (auto& core : ticks) { core[0] += ms * busy / 1000; core[2] += 1; core[3] += ms * (100 - busy) / 1000; }
}

static Process fresh(int pid) {
	const uint32_t uid = vector<uint32_t> {0, ME, ME, ME, 89, 4294967294u, 777}[rnd(7)];
	const uint64_t start = now_us - 1 - rnd(1 << 23) * (one_in(2) ? 2ull : 200000ull);  // odd, while the clock is even: never 0 / 0
	return {pid, rnd(4) * 100, uid, one_in(6) ? ME : uid, one_in(4) ? rnd(41) - 20 : 0, one_in(8) ? SZOMB : 1 + rnd(4), static_cast<long>(start / 1000000), static_cast<int>(start % 1000000),
		rnd(9) - 1, 1 + rnd(40), rnd(99999) * 16384ull, one_in(5) ? 0 : rnd(1 << 23) * 900ull, one_in(5) ? 0 : rnd(1 << 23) * 100ull};
}

static void random_updates() {
	vector<string> keys = Proc::sort_vector;
	keys.push_back("program");
	for (int n = 0; n < 70; n++) {
		const int cores = vector<int> {1, 2, 4, 14}[rnd(4)], most = 1 + rnd(14);
		begin(cores, one_in(4) ? 1 : 41, 100);
		if (one_in(4)) ticks[0] = {4294967295u - rnd(5000), 4294967295u, 77, 4294967000u};  // a core's sum wraps, then a counter
		Update u {"cpu lazy", false, one_in(2), false, LIST_OK};
		for (int s = 0, steps = 3 + rnd(4); s < steps; s++) {
			if (one_in(3)) u.key = pick(keys);
			if (one_in(4)) u.reverse = not u.reverse;
			if (one_in(6)) u.per_core = not u.per_core;
			u.no_update = one_in(4);
			u.list = one_in(9) ? 1 + rnd(2) : LIST_OK;
			std::erase_if(table, [](const auto&) { return one_in(6); });
			while (static_cast<int>(table.size()) < most and not one_in(s == 0 ? 20 : 4)) {
				const int pid = one_in(20) ? 0 : 1 + rnd(3 * most);  // a pid gone before may come back
				if (process(pid) == nullptr) table.insert(table.begin() + rnd(table.size() + 1), fresh(pid));
			}
			for (auto& p : table) {
				if (s == 0) break;
				if (one_in(12)) { p = fresh(p.pid); continue; }  // reused between two updates: btop takes it for the old one
				if (not one_in(4)) { p.user += rnd(1 << 23) * (one_in(3) ? 12ull : 2ull); p.system += rnd(1 << 20); }
				if (one_in(12)) p.user /= 2;  // a time that falls
				if (one_in(4)) { p.mem = rnd(99999) * 16384ull; p.threads = 1 + rnd(40); }
				if (one_in(10)) p.nice = rnd(41) - 20;
				if (one_in(8)) p.stat = 1 + rnd(5);
				if (one_in(10)) p.uid = one_in(2) ? ME : 0;
				if (one_in(10)) p.ruid = one_in(2) ? ME : 0;
				if (one_in(10)) p.ppid = 1;
			}
			update(u);
			if (one_in(8)) continue;  // no ticks pass
			pass(200 + 2 * rnd(2000), rnd(100));
			if (one_in(12)) ticks[0][3] -= 90000;
			if (one_in(12)) now_us -= 5'000'000;  // the clock is set back
		}
		end("random");
	}
}

// ---- the tree, the filter, the pause and the detail view, with what the keys ask for
static const vector<string> FILTERS {"", "", "", "1", "zsh", "ANNA", "logd", "launchd", "-l", "!", "!^/bin", "!root|anna", "!.*zsh.*", "!zsh", "![", "!(l", "!1$", "no such"};

static void random_trees() {
	for (int n = 0; n < 100; n++) {
		const int cores = vector<int> {1, 4, 14}[rnd(3)], most = 2 + rnd(n % 4 == 0 ? 40 : 14);
		begin(cores, 41, 100);
		Update u {pick(Proc::sort_vector), one_in(3), one_in(2), false, LIST_OK};
		u.tree = not one_in(4); u.aggregate = one_in(3); u.keep_dead = one_in(2); u.auto_collapse = one_in(3) ? 1 + rnd(3) : 0;
		if (one_in(3)) u.filter = pick(FILTERS);
		for (int s = 0, steps = 5 + rnd(8); s < steps; s++) {
			const bool settings = s > 0 and one_in(2);
			if (settings) {
				if (one_in(3)) u.key = pick(Proc::sort_vector);
				if (one_in(4)) u.reverse = not u.reverse;
				if (one_in(4)) u.tree = not u.tree;
				if (one_in(3)) u.pause = not u.pause;
				if (one_in(3)) u.filter = pick(FILTERS);
				if (one_in(6)) u.aggregate = not u.aggregate;
				if (one_in(6)) u.auto_collapse = rnd(4);
			}
			u.no_update = s > 0 and one_in(3);
			u.list = s > 0 and one_in(15) ? 1 + rnd(2) : LIST_OK;
			const auto pid = [] { return one_in(3) or table.empty() ? 1 + rnd(60) : table[rnd(table.size())].pid; };
			std::erase_if(table, [](const auto& p) { return p.pid != 1 and one_in(7); });
			if (table.empty()) { table.push_back(fresh(1)); table[0].ppid = 0; }
			while (static_cast<int>(table.size()) < most and not one_in(s == 0 ? 40 : 4)) {
				const int next = 2 + rnd(3 * most);  // a pid gone before may come back
				if (process(next) != nullptr) continue;
				auto p = fresh(next);
				p.ppid = one_in(3) ? 1 : pid();
				table.push_back(p);
			}
			for (auto& p : table) {
				if (s == 0) break;
				if (not one_in(4)) { p.user += rnd(1 << 23) * (one_in(3) ? 12ull : 2ull); p.system += rnd(1 << 20); }
				if (one_in(4)) { p.mem = rnd(99999) * 16384ull * (one_in(4) ? 9 : 1); p.threads = 1 + rnd(40); }
				if (one_in(8)) p.stat = 1 + rnd(5);
			}
			// the keys: they name a process of the list, or one that just left
			u.collapse = u.expand = u.toggle_children = u.collapse_all = -1;
			switch (rnd(9)) {
				case 0: u.collapse = pid(); break;
				case 1: u.expand = pid(); break;
				case 2: u.collapse = u.expand = pid(); break;
				case 3: u.toggle_children = pid(); break;
				case 4: u.collapse_all = 1; break;
				case 5: u.collapse = pid(); u.expand = pid(); break;
			}
			// btop looks for the selected process and for a new one of the detail view without asking whether they are there
			const auto listed = [&](int pid) { return std::ranges::any_of(Proc::current_procs, [&](const auto& p) { return static_cast<int>(p.pid) == pid; }); };
			u.selected = 0; u.selected_pid = pid(); u.start = rnd(6);
			if (listed(u.selected_pid) and process(u.selected_pid) != nullptr) u.selected = rnd(4);
			if (one_in(4)) { u.show_detailed = not one_in(4); u.detailed_pid = pid(); }
			if (u.no_update and not listed(u.detailed_pid)) u.detailed_pid = Proc::detailed.last_pid;
			update(u);
			pass(200 + 2 * rnd(2000), rnd(100));
		}
		end("tree");
	}
}

static Process mine(int pid, uint64_t user = 0, uint32_t uid = ME) { return {pid, 1, uid, uid, 0, SRUN, 1'765'990'000, 1, pid % 8, 3, 4096ull * pid, user, 0}; }

static void cases() {
	const Update lazy {"cpu lazy", false, false, false, LIST_OK}, still {"cpu lazy", false, false, true, LIST_OK};

	begin(2, 41, 100);  // a pid that leaves and comes back as another program; one that is replaced at once
	table = {mine(10, 5000), mine(11, 9000)}; update(lazy); pass(2000);
	table = {mine(11, 9500)}; update(lazy); pass(2000);
	table = {mine(10, 77), mine(11, 100)}; table[0].program = 3; table[0].sec += 9000; table[1].program = 4; table[1].sec += 9000; update(lazy); pass(2000);
	table[0].user += 100000; table[1].user += 100000; update(lazy);
	end("reused pids");

	begin(2, 41, 100);  // refused, then ours; ours, then refused, then ours again
	table = {mine(10, 5000000, 0), mine(11, 9000000), mine(12, 100, 0)}; update(lazy); pass(2000);
	table[0].uid = ME; table[0].user += 900000; table[1].uid = table[1].ruid = 0; table[1].user += 900000; table[2].uid = 89; update(lazy); pass(2000);
	table[0].user += 900000; table[1].ruid = ME; table[1].user += 900000; update(lazy); pass(2000);
	for (auto& p : table) p.user += 900000;
	update(lazy);
	end("owners change");

	begin(4, 41, 100);  // a refused pid that is replaced at once by a process of ours
	table = {mine(10, 5000000, 0)}; update(lazy); pass(2000);
	table = {mine(10, 7000000)}; table[0].usec = 2; update(lazy); pass(2000);
	table[0].user += 900000; update(lazy);
	end("refused, then replaced");

	begin(4, 41, 100);  // a zombie from the start; one that dies and stays; an exit
	table = {mine(10), mine(11, 5000000), mine(12, 5)}; table[0].stat = SZOMB; table[0].program = -1; update(lazy); pass(2000);
	table[1].stat = SZOMB; update(lazy); pass(2000);
	table.pop_back(); update(lazy);
	end("zombies");

	begin(4, 41, 100);  // no ticks between two updates: 0 / 0 for the idle, the most for the busy; then twice, then ticks again
	for (int i = 1; i < 13; i++) table.push_back(mine(i, i * 1000));
	update({"cpu direct", false, true, false, LIST_OK});
	for (int i = 0; i < 12; i += 3) table[i].user += 1000;
	update({"cpu direct", false, true, false, LIST_OK}); update({"cpu direct", true, true, false, LIST_OK}); pass(2000);
	for (auto& p : table) p.user += 700000000 / p.pid;
	update({"cpu direct", false, true, false, LIST_OK});
	end("no ticks");

	begin(1, 41, 100);  // only pid 0, so an empty list, which no_update reads again but does not sort
	table = {mine(0)}; update(lazy);
	table = {mine(0), mine(5, 5), mine(6, 6000), mine(7, 70)}; update(still); update(still); update(lazy); update({"pid", true, false, true, LIST_OK}); update({"pid", true, false, false, LIST_OK});
	table = {mine(0)}; update(still); update(lazy);
	end("empty list");

	begin(4, 41, 100);  // no list: the old one stays, and the next update counts from the last good one
	table = {mine(5, 5), mine(6, 6000), mine(7, 70)}; update({"pid", false, false, false, NO_SIZE}); update(lazy); pass(2000);
	table = {mine(6, 900000), mine(7, 1700000), mine(8, 8)}; update({"pid", false, false, false, NO_LIST}); pass(2000); update({"memory", true, false, false, NO_SIZE}); pass(2000); update(lazy);
	end("no list");

	begin(8, 41, 100);  // many busy processes: the lazy order's rotate pass, then the same list by every key without an update
	for (int i = 1; i < 31; i++) table.push_back(mine(i, (i * 7 % 30) * 1000000000ull));
	update(lazy); pass(1000);
	for (auto& p : table) p.user += (p.pid * 11 % 30) * 60000000ull;
	update({"cpu lazy", false, true, false, LIST_OK});
	for (const auto& key : Proc::sort_vector) for (bool reverse : {false, true}) update({key, reverse, true, true, LIST_OK});
	end("every order");
}

int main() {
	Shared::totalMem = 8ull << 30; Shared::arg_max = 65536; Shared::coreCount = 10; Shared::machTck = 41; Shared::clkTck = 100;
	ticks.assign(1, {1, 1, 1, 1}); now_us = 2'000'000'000;
	structs();
	sorts();
	command_lines();
	cases();
	random_updates();
	filters();
	random_trees();
	regexes();
}
