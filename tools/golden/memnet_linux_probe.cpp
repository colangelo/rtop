// Records what btop v1.4.8's own Linux mem and net collectors make of scripted machines, as
// tests/golden/memnet_linux.tsv. Linked by linux.sh against btop's unmodified linux/btop_collect.cpp, btop_shared.cpp
// and btop_tools.cpp; statvfs and getifaddrs are replaced with ld's --wrap. The files are real ones: it writes
// /etc/fstab, /etc/mtab, /sys/block and /sys/class/net, so it runs only in a throwaway container with CAP_SYS_ADMIN.
// Each row holds its files and readings, which src/collect/linux_memnet_tests.rs replays. Every case runs in a child
// process of its own: btop keeps state (the ignored mounts, the statvfs futures) that nothing can reset.
// (rtop, Apache-2.0; original, not ported)
#include <arpa/inet.h>
#include <ifaddrs.h>
#include <net/if.h>
#include <netinet/in.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <unistd.h>

#include <chrono>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>
#include <mutex>
#include <thread>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"
#include "btop_tools.hpp"

namespace fs = std::filesystem;

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"show_swap", true}, {"show_disks", true}, {"swap_disk", true}, {"net_auto", true},
		{"net_sync", true}, {"zfs_arc_cached", true}, {"use_fstab", true}, {"only_physical", true}, {"zfs_hide_datasets", false}, {"disk_free_priv", false}};
	std::unordered_map<std::string_view, string> strings {{"disks_filter", ""}, {"net_iface", ""}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu { int width = 100; }
namespace Shared { extern fs::path procPath; }
namespace Mem { int width = 20; bool redraw; extern int disk_ios; extern double old_uptime; extern vector<string> last_found; }
namespace Net {
	int width = 20; bool redraw;
	extern uint64_t timestamp; extern int errors; extern net_info empty_net;
	extern std::unordered_map<string, array<int, 2>> max_count;
}

// ---- the readings
static const string SEP_FILE = "\u00a6", SEP_PART = "\u00bb", SEP_STEP = "\u2016";
struct Vfs { bool ok; uint64_t blocks, bfree, bavail, frsize; };
static std::map<string, Vfs> vfs;
static std::mutex vfs_mutex;
struct Ent { string name; unsigned flags; int family; string ip; };  // family 0: no address
static vector<Ent> ents;
static bool ifaddrs_fail;
struct Node { ifaddrs ifa; sockaddr_storage addr; char name[32]; };

extern "C" {
int __wrap_statvfs(const char* path, struct statvfs* buf) {
	std::lock_guard lock(vfs_mutex);
	const auto it = vfs.find(path);
	if (it == vfs.end() or not it->second.ok) { errno = EIO; return -1; }
	*buf = {}; buf->f_blocks = it->second.blocks; buf->f_bfree = it->second.bfree; buf->f_bavail = it->second.bavail; buf->f_frsize = it->second.frsize;
	return 0;
}
int __wrap_getifaddrs(ifaddrs** out) {
	*out = nullptr;
	if (ifaddrs_fail) return -1;
	ifaddrs** tail = out;
	for (const auto& e : ents) {
		auto* n = new Node{};
		snprintf(n->name, sizeof n->name, "%s", e.name.c_str());
		n->ifa.ifa_name = n->name; n->ifa.ifa_flags = e.flags;
		if (e.family != 0) {
			n->addr.ss_family = e.family;
			if (e.family == AF_INET) inet_pton(AF_INET, e.ip.c_str(), &reinterpret_cast<sockaddr_in*>(&n->addr)->sin_addr);
			if (e.family == AF_INET6) inet_pton(AF_INET6, e.ip.c_str(), &reinterpret_cast<sockaddr_in6*>(&n->addr)->sin6_addr);
			n->ifa.ifa_addr = reinterpret_cast<sockaddr*>(&n->addr);
		}
		*tail = &n->ifa; tail = &n->ifa.ifa_next;
	}
	return 0;
}
void __wrap_freeifaddrs(ifaddrs* p) { while (p) { auto* next = p->ifa_next; delete reinterpret_cast<Node*>(p); p = next; } }
}

static uint32_t state;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static uint64_t big(int bits) { uint64_t v = 0; for (int i = 0; i < bits; i += 16) v = (v << 16) | rnd(1 << 16); return bits >= 64 ? v : v & ((1ull << bits) - 1); }
static string pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }
static string join(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + std::to_string(v); return out; }
static void pause(int ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); }
static string num(uint64_t v) { return std::to_string(v); }

/// The files of one step, by the path below "/"; the second of the pair is a modification time (0: now)
using World = std::map<string, std::pair<string, int>>;

static string escape(const string& s) {
	string out;
	for (const char c : s) {
		if (c == '\\') out += "\\\\";
		else if (c == '\n') out += "\\n";
		else if (c == '\t') out += "\\t";
		else out += c;
	}
	return out;
}

/// Put a world on the real paths: /proc's files go below Shared::procPath
static string place(const World& world) {
	const fs::path proc = Shared::procPath;
	fs::remove_all(proc); fs::create_directories(proc);
	for (const char* dir : {"/sys/block", "/sys/class/net"})
		for (const auto& entry : fs::directory_iterator(dir)) fs::remove_all(entry.path());
	fs::remove("/etc/fstab"); fs::remove("/etc/mtab");
	string out;
	for (const auto& [path, file] : world) {
		const fs::path real = path.starts_with("proc/") ? proc / path.substr(5) : fs::path("/" + path);
		fs::create_directories(real.parent_path());
		std::ofstream(real) << file.first;
		if (file.second != 0) {
			const timeval times[2] = {{file.second, 0}, {file.second, 0}};
			utimes(real.c_str(), times);
		}
		out += (out.empty() ? "" : SEP_FILE) + path + SEP_PART + num(file.second) + SEP_PART + escape(file.first);
	}
	return out;
}

struct Fsys { const char *dev, *mp, *type; };
static const vector<Fsys> pool = {
	{"/dev/fkda2", "/", "ext4"}, {"/dev/fkda1", "/boot", "vfat"}, {"/dev/fknvme0n1p3", "/home", "btrfs"},
	{"/dev/fkdb1", "/mnt/my\\040disk", "ext4"}, {"/dev/fkdc1", "/mnt/swap", "ext4"}, {"tmpfs", "/run", "tmpfs"},
	{"proc", "/proc", "proc"}, {"/dev/fkloop3", "/snap/x", "squashfs"}, {"server:/export", "/mnt/nfs", "nfs4"},
	{"tank", "/tank", "zfs"}, {"tank/data", "/tank/data", "zfs"}, {"tank/data/more", "/tank/more", "zfs"},
	{"overlay", "/", "overlay"}, {"/dev/fkdd", "/mnt/whole", "xfs"}, {"/dev/fkmissing1", "/mnt/odd\\134040name", "ext4"},
	{"/dev/fkde1", "/mnt/nine\\058", "ext4"}};

static string unescaped(const string& s) {
	if (s == "/mnt/my\\040disk") return "/mnt/my disk";
	if (s == "/mnt/odd\\134040name") return "/mnt/odd\\040name";
	if (s == "/mnt/nine\\058") return "/mnt/nine0";  // 8 is no octal digit, yet counts
	return s;
}

static void mem_case(int n) {
	state = 20261229u + n * 7919u;
	for (int i = 0; i < 8; i++) rnd(2);
	const bool show_swap = rnd(4) != 0, swap_disk = rnd(3) != 0, show_disks = rnd(12) != 0, arc = rnd(3) != 0;
	const bool use_fstab = rnd(2) == 0, only_physical = rnd(3) != 0;
	bool hide = rnd(3) == 0, free_priv = rnd(3) == 0;
	const string filter = pick({"", "", "", "", "/ /boot", "exclude=/boot /run", "/home", "exclude=", "  "});
	Mem::width = 1 + rnd(5);
	Config::bools["show_swap"] = show_swap; Config::bools["swap_disk"] = swap_disk; Config::bools["show_disks"] = show_disks;
	Config::bools["zfs_arc_cached"] = arc; Config::bools["use_fstab"] = use_fstab; Config::bools["only_physical"] = only_physical;
	Config::strings["disks_filter"] = filter;
	Mem::old_uptime = 0;

	// the block devices and the pool's datasets that exist in this case, and their counters
	std::map<string, array<uint64_t, 4>> blocks, objsets;
	for (const char* path : {"sys/block/fkda/stat", "sys/block/fkda/fkda1/stat", "sys/block/fkda/fkda2/stat", "sys/block/fknvme0n1/stat",
			"sys/block/fknvme0n1/fknvme0n1p3/stat", "sys/block/fkdb/stat", "sys/block/fkdb/fkdb1/stat", "sys/block/fkdc/fkdc1/stat", "sys/block/fkdc/stat",
			"sys/block/fkdd/stat", "sys/block/fkde/stat", "sys/block/overlay/stat"})
		if (rnd(6) != 0) blocks[path] = {big(20), big(20), big(14), 0};
	const bool arcstats = rnd(3) != 0, has_fstab = rnd(14) != 0, has_mtab = rnd(3) != 0;
	const vector<std::pair<string, string>> datasets = {{"tank/objset-0x36", "tank"}, {"tank/objset-0x87", "tank/data"}, {"tank/objset-0x9a", "tank/data/more"}};
	for (const auto& [file, name] : datasets) if (rnd(6) != 0) objsets[file] = {big(14), big(30), big(14), big(30)};

	string fstab = "# made up\n", fstab_at;
	int fstab_time = 1000 + rnd(1000);
	const auto make_fstab = [&] {
		fstab = "# made up\n\n";
		for (const auto& f : pool) {
			if (rnd(3) == 0) continue;
			if (rnd(9) == 0) fstab += "#" + string(f.dev) + " " + f.mp + " " + f.type + " defaults 0 0\n";
			// fstab holds what an fstab would: btop does not undo the escapes there
			else {  // one number after the other: compilers differ in the order of operands
				const string mp = rnd(2) ? unescaped(f.mp) : string(f.mp);
				fstab += string(f.dev) + " " + mp + " " + f.type + " defaults 0 " + num(rnd(3)) + "\n";
			}
		}
		if (rnd(3) == 0) fstab += "UUID=0000 none swap sw 0 0\n/dev/fkda3 swap swap sw 0 0\n";
		if (rnd(8) == 0) fstab += "lonely\n/dev/next /run tmpfs defaults 0 0\n";
		if (rnd(4) == 0 and not fstab.empty()) fstab.pop_back();
	};
	make_fstab();

	double uptime = 100 + rnd(100000);
	uint64_t total_kb = (1ull << (22 + rnd(5))) + big(16);
	string in, out;
	const int steps = 3 + rnd(5);
	vector<Fsys> present;
	for (const auto& f : pool) if (rnd(f.mp == string("/") ? 2 : 3) != 0) present.push_back(f);
	for (int s = 0; s < steps; s++) {
		if (rnd(5) == 0) {
			present.clear();
			for (const auto& f : pool) if (rnd(3) != 0) present.push_back(f);
		}
		if (rnd(10) == 0) hide = not hide;
		if (rnd(10) == 0) free_priv = not free_priv;
		if (rnd(6) == 0) { make_fstab(); fstab_time += rnd(2); }
		Config::bools["zfs_hide_datasets"] = hide; Config::bools["disk_free_priv"] = free_priv;

		World w;
		//? /proc/meminfo, in a real kernel's order with lines left out or moved
		const auto line = [](const string& label, uint64_t kb) { return label + ":" + string(8, ' ') + num(kb) + " kB\n"; };
		const uint64_t swap = rnd(4) == 0 ? 0 : big(24);
		string meminfo = line("MemTotal", total_kb) + line("MemFree", big(32) % total_kb);
		if (rnd(8) != 0) meminfo += line("MemAvailable", rnd(20) == 0 ? total_kb * 2 : big(32) % total_kb);
		meminfo += line("Buffers", big(16));
		if (rnd(12) != 0) meminfo += line("Cached", big(32) % total_kb);
		meminfo += line("SwapCached", 0) + line("Active", big(20));
		if (rnd(15) == 0) meminfo += line("Dirty", big(8));
		if (rnd(15) != 0) meminfo += line("SwapTotal", swap);
		if (rnd(15) != 0) meminfo += line("SwapFree", swap ? big(32) % swap : 0);
		meminfo += line("Dirty", big(8));
		meminfo += line("DirectMap4k", big(20));
		w["proc/meminfo"] = {meminfo, 0};
		w["proc/uptime"] = {num((uint64_t)uptime) + "." + num(10 + rnd(90)) + " 5.00\n", 0};
		if (rnd(4) != 0) uptime += rnd(5); // sometimes the same second again
		if (arcstats) {
			const string least = num(big(32)), size = num(big(34));
			w["proc/spl/kstat/zfs/arcstats"] = {"13 1 0x01 123 33456 1 2\nname                            type data\nhits    4    5\nc_min                           4    "
				+ least + "\nc_max    4    9\nsize                            4    " + size + "\nl2_size 4 1\n", 0};
		}
		w["proc/filesystems"] = {string("nodev\tsysfs\nnodev\ttmpfs\nnodev\tproc\n\text4\n\tvfat\n\tsquashfs\n") + (rnd(4) ? "\tbtrfs\n" : "") + "\txfs\nnodev\tnfs4\nnodev\toverlay\n", 0};
		if (has_fstab) w["etc/fstab"] = {fstab, fstab_time};
		string mounts;
		for (const auto& f : present) mounts += string(f.dev) + " " + f.mp + " " + f.type + " rw,relatime 0 0\n";
		if (rnd(10) == 0 and not mounts.empty()) mounts.pop_back();
		w[has_mtab ? "etc/mtab" : "proc/self/mounts"] = {mounts, 0};

		//? block devices
		for (auto& [path, c] : blocks) {
			if (rnd(10) == 0) { c[0] /= 2; c[1] /= 2; c[2] /= 2; }
			else { c[0] += rnd(3) ? rnd(5000) : 0; c[1] += rnd(3) ? rnd(9000) : 0; c[2] += rnd(3) ? rnd(rnd(2) ? 500 : 9000) : 0; }
			const string n[] {num(big(10)), num(big(8)), num(big(8)), num(big(8)), num(big(8))};
			string stat = "    " + n[0] + "        3   " + num(c[0]) + "      " + n[1] + "     " + n[2] + "        7    " + num(c[1])
				+ "     " + n[3] + "        0     " + num(c[2]) + "     " + n[4] + "        0        0\n";
			// (no line cut short: btop would then take a variable it never set, or another disk's in its hash map's
			// order. /sys writes whole lines)
			w[path] = {stat, 0};
		}
		//? ZFS kstats
		for (const auto& [file, name] : datasets) {
			if (not objsets.contains(file)) continue;
			auto& c = objsets[file];
			for (auto& v : c) v = rnd(10) == 0 ? v / 2 : v + rnd(100000);
			const auto kv = [](const string& key, const string& type, const string& value) { return key + string(32 - key.size(), ' ') + type + "    " + value + "\n"; };
			w["proc/spl/kstat/zfs/" + file] = {"28 1 0x01 7 2160 123456 789012\nname                            type data\n" + kv("dataset_name", "7", name)
				+ kv("writes", "4", num(c[0])) + kv("nwritten", "4", num(c[1])) + kv("reads", "4", num(c[2])) + kv("nread", "4", num(c[3])) + kv("nunlinks", "4", "0"), 0};
		}
		{
			std::lock_guard lock(vfs_mutex);
			vfs.clear();
			for (const auto& f : pool) {
				const uint64_t total = rnd(9) == 0 ? 0 : big(31);
				const uint64_t bfree = total ? big(31) % total : 0;
				vfs[unescaped(f.mp)] = {rnd(30) != 0, total, bfree, bfree - (bfree ? big(31) % bfree / 4 : 0), rnd(2) ? 4096u : 512u};
			}
		}
		string step = place(w) + SEP_FILE + "?vfs" + SEP_PART + "0" + SEP_PART;
		bool first = true;
		for (const auto& [mp, v] : vfs) {
			step += (first ? "" : ";") + escape(mp) + ">" + std::to_string(v.ok) + ">" + join(array{v.blocks, v.bfree, v.bavail, v.frsize});
			first = false;
		}
		step += SEP_FILE + "?set" + SEP_PART + "0" + SEP_PART + std::to_string(hide) + " " + std::to_string(free_priv);
		in += (s ? SEP_STEP : "") + step;

		Mem::redraw = false;
		auto& mem = Mem::collect();
		pause(60);  // btop's statvfs futures finish meanwhile

		string o = std::to_string(Mem::has_swap) + " " + std::to_string(Mem::disk_ios) + " " + std::to_string(Mem::redraw) + " " + num(Mem::get_totalMem()) + " ";
		for (const char* name : {"used", "available", "cached", "free", "swap_total", "swap_used", "swap_free"}) o += string(name) + ":" + num(mem.stats.at(name)) + ";";
		for (const char* name : {"used", "available", "cached", "free", "swap_used", "swap_free"}) o += string(name) + "=" + join(mem.percent.at(name)) + ";";
		o += " ";
		for (size_t i = 0; i < mem.disks_order.size(); i++) o += (i ? "," : "") + mem.disks_order[i];
		o += " ";
		std::map<string, Mem::disk_info> sorted(mem.disks.begin(), mem.disks.end());
		first = true;
		for (const auto& [mp, d] : sorted) {
			o += (first ? "" : ";") + mp + ">" + d.name + ">" + d.dev.string() + ">" + join(array{d.total, d.used, d.free}) + ">" + join(array{d.used_percent, d.free_percent})
				+ ">" + join(d.io_read) + ">" + join(d.io_write) + ">" + join(d.io_activity);
			first = false;
		}
		out += (s ? SEP_STEP : "") + escape(o);
	}
	printf("mem\t%d %d %d %d %d %d %d\t%s\t%s\t%s\n", show_swap, swap_disk, show_disks, arc, use_fstab, only_physical, Mem::width, filter.c_str(), in.c_str(), out.c_str());
}

static void net_case(int n) {
	state = 20261230u + n * 104729u;
	for (int i = 0; i < 8; i++) rnd(2);
	const vector<string> names = {"lo", "eth0", "eth1", "wg0", "veth12ab", "br0"};
	const vector<string> ips4 = {"127.0.0.1", "192.0.2.20", "198.51.100.7", "203.0.113.107"};
	const vector<string> ips6 = {"::1", "fe80::1", "fe80::1122:3344:5566:7788", "2001:db8::42"};
	const bool net_auto = rnd(5) != 0, net_sync = rnd(2);
	const string iface = pick({"", "", "", "eth0", "wg0", "nope"});
	Config::bools["net_auto"] = net_auto; Config::bools["net_sync"] = net_sync; Config::strings["net_iface"] = iface;
	Net::width = 1 + rnd(6);
	std::map<string, array<uint64_t, 2>> counters;
	for (const auto& name : names) counters[name] = {rnd(4) == 0 ? ~0ull - big(20) : big(36), big(34)};
	string in, out;
	const int steps = 3 + rnd(14);
	for (int s = 0; s < steps; s++) {
		ents.clear();
		ifaddrs_fail = rnd(14) == 0;
		World w;
		for (const auto& name : names) {
			if (name != "lo" and rnd(6) == 0) continue;
			const unsigned flags = IFF_UP | (rnd(3) ? IFF_RUNNING : 0);
			const int entries = 1 + rnd(4);
			const bool no_ip = rnd(4) == 0;  // only a packet entry: the hardware address shows
			for (int e = 0; e < entries; e++) {
				const string family = no_ip ? "p" : pick({"p", "p", "4", "6", "0"});
				const int f = family == "p" ? AF_PACKET : family == "4" ? AF_INET : family == "6" ? AF_INET6 : 0;
				const string ip = f == AF_INET ? ips4[rnd(4)] : f == AF_INET6 ? ips6[rnd(4)] : "";
				ents.push_back({name, e == 0 ? flags : flags ^ (rnd(2) ? IFF_RUNNING : 0), f, ip});
			}
			const string dir = "sys/class/net/" + name + "/";
			if (rnd(8) != 0) w[dir + "address"] = {"02:00:5e:00:00:0" + num(rnd(10)) + "\n", 0};
			auto& c = counters[name];
			for (auto& v : c) v = rnd(15) == 0 ? big(10) : v + (rnd(3) ? big(rnd(2) ? 14 : 24) : 0);
			const char* files[2] = {"statistics/rx_bytes", "statistics/tx_bytes"};
			for (int d = 0; d < 2; d++) {
				const int how = rnd(30);
				if (how == 0) continue;
				w[dir + files[d]] = {how == 1 ? "\n" : how == 2 ? "junk\n" : how == 3 ? " " + num(c[d]) + "x\n" : num(c[d]) + "\n", 0};
			}
		}
		string zero;
		if (rnd(9) == 0 and not Net::selected_iface.empty() and Net::current_net.contains(Net::selected_iface)) {
			const uint64_t offset = big(rnd(2) ? 20 : 40);
			Net::current_net.at(Net::selected_iface).stat.at("download").offset = offset;
			zero = Net::selected_iface + ">" + num(offset);
		}
		string step = place(w) + SEP_FILE + "?ifs" + SEP_PART + "0" + SEP_PART;
		for (size_t i = 0; i < ents.size(); i++) {
			const char* fam = ents[i].family == AF_PACKET ? "p" : ents[i].family == AF_INET ? "4" : ents[i].family == AF_INET6 ? "6" : "0";
			step += (i ? ";" : "") + ents[i].name + ">" + num(ents[i].flags) + ">" + fam + ">" + ents[i].ip;
		}
		step += SEP_FILE + "?fail" + SEP_PART + "0" + SEP_PART + (ifaddrs_fail ? "1" : "0");
		step += SEP_FILE + "?zero" + SEP_PART + "0" + SEP_PART + zero;

		Net::redraw = false;
		const auto& net = Net::collect();
		step += SEP_FILE + "?time" + SEP_PART + "0" + SEP_PART + num(Net::timestamp);
		in += (s ? SEP_STEP : "") + step;

		string o = std::to_string(Net::redraw) + " " + std::to_string(Net::rescale) + " " + std::to_string(Net::errors) + " [" + Net::selected_iface + "] "
			+ join(array{Net::graph_max.at("download"), Net::graph_max.at("upload")}) + " "
			+ join(array{Net::max_count.at("download")[0], Net::max_count.at("download")[1], Net::max_count.at("upload")[0], Net::max_count.at("upload")[1]}) + " ";
		for (size_t i = 0; i < Net::interfaces.size(); i++) o += (i ? "," : "") + Net::interfaces[i];
		if (&net == &Net::empty_net) o += " empty";
		else {
			o += " [" + net.ipv4 + "] [" + net.ipv6 + "] " + std::to_string(net.connected);
			for (const char* d : {"download", "upload"}) {
				const auto& st = net.stat.at(d);
				o += string(" ") + d + "=" + join(net.bandwidth.at(d)) + ">" + join(array{st.speed, st.top, st.total, st.last, st.offset, st.rollover});
			}
		}
		out += (s ? SEP_STEP : "") + escape(o);
		pause(1 + rnd(4));
	}
	printf("net\t%d %d %d\t%s\t%s\t%s\n", net_auto, net_sync, Net::width, iface.c_str(), in.c_str(), out.c_str());
}

int main(int argc, char**) {
	// only in the rig: this writes /etc and mounts over /sys
	if (argc != 1 or not fs::exists("/.dockerenv")) return fprintf(stderr, "run me in the rig's container\n"), 2;
	if (mount("tmpfs", "/sys/block", "tmpfs", 0, nullptr) != 0 or mount("tmpfs", "/sys/class/net", "tmpfs", 0, nullptr) != 0)
		return perror("mount"), 2;
	Shared::procPath = "/tmp/fxproc";
	for (int n = 0; n < 40 + 40; n++) {
		fflush(stdout);
		const pid_t child = fork();
		if (child == 0) {
			if (n < 40) mem_case(n); else net_case(n - 40);
			fflush(stdout);
			_exit(0);
		}
		int status = 0;
		if (child < 0 or waitpid(child, &status, 0) != child or status != 0) return fprintf(stderr, "case %d failed: %d\n", n, status), 1;
	}
}
