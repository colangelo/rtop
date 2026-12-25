// Records what btop v1.4.8's own macOS mem and net collectors make of scripted readings, and Input::process of the net
// box's keys, as tests/golden/memnet.tsv. Linked by build.sh against btop's unmodified osx/btop_collect.cpp,
// btop_shared.cpp, btop_input.cpp, btop_draw.cpp, btop_theme.cpp and btop_config.cpp. The fakes below replace the
// system calls (this program's own definitions win over the libraries'). Each row holds its readings, which
// src/collect/mem.rs and net.rs replay (rtop, Apache-2.0; original, not ported).
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>
#include <arpa/inet.h>
#include <ifaddrs.h>
#include <mach/mach.h>
#include <net/if.h>
#include <net/if_dl.h>
#include <net/route.h>
#include <netinet/in.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/statvfs.h>
#include <sys/sysctl.h>

#include <chrono>
#include <cstdio>
#include <cstring>
#include <map>
#include <mutex>
#include <thread>

#include "btop_config.hpp"
#include "btop_input.hpp"
#include "btop_log.hpp"
#include "btop_menu.hpp"
#include "btop_shared.hpp"
#include "btop_tools.hpp"

void clean_quit(int) { exit(1); }
namespace Global { atomic<bool> resized; string overlay, clock, exit_error_msg; }
namespace Menu { atomic<bool> active; bool redraw; void show(int, int) {} }
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner {
	Tools::atomic_waiting_lock active; atomic<bool> stopping, redraw; bool pause_output;
	static int asked = -1;  // no_update of the run the key asked for
	void run(const string&, bool no_update, bool) { asked = no_update; }
}
namespace Shared { extern uint64_t totalMem; extern long pageSize; }
namespace Mem { extern int disk_ios; extern vector<string> last_found; extern mem_info current_mem; }
namespace Net {
	extern uint64_t timestamp; extern int errors; extern net_info empty_net;
	extern std::unordered_map<string, array<int, 2>> max_count;
}

// ---- the readings
struct Mnt { string mp, dev, type; uint64_t bfree; int iosize; };
static vector<Mnt> mounts;
static vector<struct statfs> mnt_buf;
struct Vfs { bool ok; uint64_t blocks, bfree, frsize; };
static std::map<string, Vfs> vfs;
static std::mutex vfs_mutex;
struct Vol { bool parent, whole; string bsd; bool has_group; string group; bool has_stats; int64_t read, write; };
static vector<Vol> vols;
static size_t next_vol;
static array<uint64_t, 4> vm;  // free, external, active, wired
static array<uint64_t, 3> swp; // total, available, used
struct Ent { string name; unsigned flags; int family; string ip; };  // family 0: no address
static vector<Ent> ents;
static vector<std::tuple<string, uint64_t, uint64_t>> ifstat;
static bool ifaddrs_fail;

static string cf(CFStringRef s) { char b[200]; CFStringGetCString(s, b, 200, kCFStringEncodingUTF8); return b; }
static void number(CFMutableDictionaryRef d, const char* key, int64_t v) {
	auto k = CFStringCreateWithCString(nullptr, key, kCFStringEncodingASCII);
	auto n = CFNumberCreate(nullptr, kCFNumberSInt64Type, &v);
	CFDictionarySetValue(d, k, n); CFRelease(k); CFRelease(n);
}
struct Node { ifaddrs ifa; sockaddr_storage addr; char name[32]; };

extern "C" {
kern_return_t host_statistics64(host_t, host_flavor_t, host_info64_t info, mach_msg_type_number_t* count) {
	auto* p = reinterpret_cast<vm_statistics64_t>(info);
	memset(p, 0, *count * sizeof(integer_t));
	p->free_count = vm[0]; p->external_page_count = vm[1]; p->active_count = vm[2]; p->wire_count = vm[3];
	return KERN_SUCCESS;
}
int sysctl(int* name, u_int namelen, void* oldp, size_t* oldlenp, void*, size_t) {
	if (namelen == 2 and name[0] == CTL_VM and name[1] == VM_SWAPUSAGE) {
		auto* s = static_cast<xsw_usage*>(oldp);
		*s = {}; s->xsu_total = swp[0]; s->xsu_avail = swp[1]; s->xsu_used = swp[2];
		return 0;
	}
	if (namelen == 6 and name[0] == CTL_NET and name[4] == NET_RT_IFLIST2) {
		string buf;
		for (const auto& [iface, in, out] : ifstat) {
			if_msghdr2 m{}; sockaddr_dl d{};
			m.ifm_msglen = sizeof m + sizeof d; m.ifm_type = RTM_IFINFO2;
			m.ifm_data.ifi_ibytes = in; m.ifm_data.ifi_obytes = out;
			d.sdl_len = sizeof d; d.sdl_family = AF_LINK; d.sdl_nlen = iface.size(); memcpy(d.sdl_data, iface.data(), iface.size());
			buf.append(reinterpret_cast<char*>(&m), sizeof m).append(reinterpret_cast<char*>(&d), sizeof d);
			if_msghdr2 other{}; other.ifm_msglen = sizeof other; other.ifm_type = RTM_NEWMADDR2;  // a message to skip
			buf.append(reinterpret_cast<char*>(&other), sizeof other);
		}
		if (oldp != nullptr) memcpy(oldp, buf.data(), std::min(*oldlenp, buf.size()));
		*oldlenp = buf.size();
		return 0;
	}
	errno = ENOENT;
	return -1;
}
int getmntinfo(struct statfs** out, int) {
	mnt_buf.assign(mounts.size(), {});
	for (size_t i = 0; i < mounts.size(); i++) {
		auto& st = mnt_buf[i];
		strlcpy(st.f_mntonname, mounts[i].mp.c_str(), sizeof st.f_mntonname);
		strlcpy(st.f_mntfromname, mounts[i].dev.c_str(), sizeof st.f_mntfromname);
		strlcpy(st.f_fstypename, mounts[i].type.c_str(), sizeof st.f_fstypename);
		st.f_bfree = mounts[i].bfree; st.f_iosize = mounts[i].iosize;
	}
	*out = mnt_buf.data();
	return mounts.size();
}
int statvfs(const char* path, struct statvfs* buf) {
	std::lock_guard lock(vfs_mutex);
	const auto it = vfs.find(path);
	if (it == vfs.end() or not it->second.ok) { errno = EIO; return -1; }
	*buf = {}; buf->f_blocks = it->second.blocks; buf->f_bfree = it->second.bfree; buf->f_frsize = it->second.frsize;
	return 0;
}
CFMutableDictionaryRef IOServiceMatching(const char*) { return CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks); }
kern_return_t IOServiceGetMatchingServices(mach_port_t, CFDictionaryRef matching, io_iterator_t* it) { if (matching) CFRelease(matching); next_vol = 0; *it = 7; return KERN_SUCCESS; }
io_object_t IOIteratorNext(io_iterator_t) { return next_vol < vols.size() ? 100 + next_vol++ : 0; }
kern_return_t IOObjectRelease(io_object_t) { return KERN_SUCCESS; }
kern_return_t IORegistryEntryGetParentEntry(io_registry_entry_t e, const io_name_t, io_registry_entry_t* parent) {
	*parent = vols.at(e - 100).parent ? 1000 + (e - 100) : 0;
	return KERN_SUCCESS;
}
CFTypeRef IORegistryEntryCreateCFProperty(io_registry_entry_t e, CFStringRef key, CFAllocatorRef, IOOptionBits) {
	const auto& v = vols.at(e - 1000);
	const string k = cf(key);
	if (k == "Whole") return CFRetain(v.whole ? kCFBooleanTrue : kCFBooleanFalse);
	if (k == "BSD Name") return CFStringCreateWithCString(nullptr, v.bsd.c_str(), kCFStringEncodingASCII);
	if (k == "VolGroupMntFromName" and v.has_group) return CFStringCreateWithCString(nullptr, v.group.c_str(), kCFStringEncodingASCII);
	return nullptr;
}
kern_return_t IORegistryEntryCreateCFProperties(io_registry_entry_t e, CFMutableDictionaryRef* props, CFAllocatorRef, IOOptionBits) {
	const auto& v = vols.at(e - 1000);
	auto* d = CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	if (v.has_stats) {
		auto* st = CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
		number(st, "Bytes read from block device", v.read);
		number(st, "Bytes written to block device", v.write);
		CFDictionarySetValue(d, CFSTR("Statistics"), st);
		CFRelease(st);
	}
	*props = d;
	return KERN_SUCCESS;
}
int getifaddrs(ifaddrs** out) {
	*out = nullptr;
	if (ifaddrs_fail) return -1;
	ifaddrs** tail = out;
	for (const auto& e : ents) {
		auto* n = new Node{};
		strlcpy(n->name, e.name.c_str(), sizeof n->name);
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
void freeifaddrs(ifaddrs* p) { while (p) { auto* next = p->ifa_next; delete reinterpret_cast<Node*>(p); p = next; } }
}

static uint32_t state = 20261227;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static uint64_t big(int bits) { uint64_t v = 0; for (int i = 0; i < bits; i += 16) v = (v << 16) | rnd(1 << 16); return bits >= 64 ? v : v & ((1ull << bits) - 1); }
static const char* pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }
static string join(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + std::to_string(v); return out; }
static void pause(int ms) { std::this_thread::sleep_for(std::chrono::milliseconds(ms)); }

static void mem_cases() {
	struct Fs { const char *mp, *dev, *type; };
	const vector<Fs> pool = {{"/", "/dev/fk3s1s1", "apfs"}, {"/dev", "devfs", "devfs"}, {"/System/Volumes/VM", "/dev/fk3s6", "apfs"},
		{"/System/Volumes/Data", "/dev/fk3s5", "apfs"}, {"/System/Volumes/Data/home", "map auto_home", "autofs"},
		{"/Volumes/A", "/dev/fk7s1", "apfs"}, {"/Volumes/B", "/dev/fk8s1", "hfs"}, {"/Volumes/B2", "/dev/fk8s1", "hfs"},
		{"/private/var/x", "/dev/fk9s1", "apfs"}, {"/mnt", "/dev/fk10s1", "apfs"}};
	const vector<Vol> vol_pool = {{true, false, "fk3s1", true, "/dev/fk3s1s1"}, {true, false, "fk3s6", false, ""}, {true, false, "fk3s5", true, "/dev/fk3s5"},
		{true, false, "fk7s1", true, ""}, {true, false, "fk8s1", false, ""}, {true, true, "fk3", false, ""}, {false, false, "fk9s1", false, ""},
		{true, false, "fk9s1", false, ""}, {true, false, "zz1", true, "/dev/zz1"}, {true, false, "fk3s5", false, ""}};
	for (int n = 0; n < 80; n++) {
		Mem::current_mem = {}; Mem::has_swap = false; Mem::last_found.clear(); Mem::disk_ios = 0;
		const bool show_swap = rnd(4) != 0, swap_disk = rnd(3) != 0, show_disks = rnd(10) != 0;
		const char* filter = pick({"", "", "", "/ /Volumes/A", "exclude=/System/Volumes/VM /dev", "exclude=/Volumes/B", "/Volumes/A", "exclude="});
		Config::bools["show_swap"] = show_swap; Config::bools["swap_disk"] = swap_disk; Config::bools["show_disks"] = show_disks;
		Config::strings["disks_filter"] = filter;
		Mem::width = 1 + rnd(5);
		Shared::totalMem = uint64_t(pick({"8", "64", "128"})[0] == '8' ? 8 : rnd(2) ? 64 : 128) << 30;
		Shared::pageSize = rnd(2) ? 16384 : 4096;
		vols.clear();
		for (const auto& v : vol_pool) if (rnd(5) != 0) { vols.push_back(v); vols.back().has_stats = rnd(6) != 0; vols.back().read = big(40); vols.back().write = big(40); }
		// the readings of a step: vm, swap, mounts, statvfs, volumes
		const auto readings = [&] {
			string in = join(vm) + "#" + join(swp) + "#";
			for (size_t i = 0; i < mounts.size(); i++)
				in += (i ? ";" : "") + mounts[i].mp + ">" + mounts[i].dev + ">" + mounts[i].type + ">" + std::to_string(mounts[i].bfree) + ">" + std::to_string(mounts[i].iosize);
			in += "#";
			bool first = true;
			for (const auto& [mp, v] : vfs) { in += (first ? "" : ";") + mp + ">" + std::to_string(v.ok) + ">" + join(array{v.blocks, v.bfree, v.frsize}); first = false; }
			in += "#";
			for (size_t i = 0; i < vols.size(); i++) {
				const auto& v = vols[i];
				in += (i ? ";" : "") + std::to_string(v.parent) + ">" + std::to_string(v.whole) + ">" + v.bsd + ">" + std::to_string(v.has_group) + ">" + v.group + ">" + std::to_string(v.has_stats) + ">" + std::to_string(v.read) + ">" + std::to_string(v.write);
			}
			return in;
		};
		string in, out;
		const int steps = 2 + rnd(5);
		for (int s = 0; s < steps; s++) {
			mounts.clear();
			for (const auto& f : pool) if (rnd(f.mp == string("/") ? 8 : 4) != 0) mounts.push_back({f.mp, f.dev, f.type, big(32), rnd(2) ? 4096 : 1048576});
			{
				std::lock_guard lock(vfs_mutex);
				vfs.clear();
				for (const auto& m : mounts) {
					const uint64_t blocks = rnd(9) == 0 ? 0 : big(31);
					vfs[m.mp] = {rnd(7) != 0, blocks, blocks ? big(31) % blocks : 0, rnd(2) ? 4096u : 512u};
				}
			}
			const uint64_t pages = Shared::totalMem / Shared::pageSize;
			for (auto& v : vm) v = big(30) % (rnd(20) == 0 ? pages * 2 : pages / 3);
			const uint64_t total = rnd(3) == 0 ? 0 : uint64_t(1 + rnd(4)) << 30, used = total ? big(32) % total : 0;
			swp = {total, total - used, used};
			for (auto& v : vols) { if (rnd(8) == 0) { v.read /= 2; } else { v.read += rnd(4) ? rnd(3 << 20) : 0; } v.write += rnd(3) ? big(22) : 0; }

			in += (s ? "|" : "") + readings();
			Mem::redraw = false;
			auto& mem = Mem::collect();
			pause(60);  // btop's statvfs futures finish meanwhile, also on a busy Mac

			out += (s ? "|" : "") + std::to_string(Mem::has_swap) + " " + std::to_string(Mem::disk_ios) + " " + std::to_string(Mem::redraw) + " ";
			for (const char* name : {"used", "available", "cached", "free", "swap_used", "swap_free"}) out += string(name) + "=" + join(mem.percent.at(name)) + ";";
			out += " ";
			for (size_t i = 0; i < mem.disks_order.size(); i++) out += (i ? "," : "") + mem.disks_order[i];
			out += " ";
			std::map<string, Mem::disk_info> sorted(mem.disks.begin(), mem.disks.end());
			bool first = true;
			for (const auto& [mp, d] : sorted) {
				out += (first ? "" : ";") + mp + ">" + d.name + ">" + d.dev.string() + ">" + join(array{d.total, d.used, d.free}) + ">" + join(array{d.used_percent, d.free_percent})
					+ ">" + join(d.io_read) + ">" + join(d.io_write) + ">" + join(d.io_activity);
				first = false;
			}
		}
		// btop keeps each finished statvfs reading until its disk takes it, also across cases (a static of Mem::collect).
		// Two collects with every disk of the pool, unfiltered, with readings that fail, take most of them; the rows keep
		// them as steps marked C, whose results are not compared, so the replay carries the same readings over
		{ std::lock_guard lock(vfs_mutex); vfs.clear(); }
		mounts.clear();
		for (const auto& f : pool) mounts.push_back({f.mp, f.dev, f.type, 0, 4096});
		Config::bools["show_disks"] = true; Config::strings["disks_filter"] = "";
		for (int i = 0; i < 2; i++) { in += "|C" + readings(); out += "|-"; Mem::collect(); pause(60); }
		printf("mem\t%d %d %d %d %llu %ld\t%s\t%s\t%s\n", show_swap, swap_disk, show_disks, Mem::width, (unsigned long long)Shared::totalMem, Shared::pageSize, filter, in.c_str(), out.c_str());
	}
}

// What the program holds after a collect that returned <net>
static string shown(const Net::net_info& net) {
	string out = std::to_string(Net::redraw) + " " + std::to_string(Net::rescale) + " " + std::to_string(Net::errors) + " [" + Net::selected_iface + "] "
		+ join(array{Net::graph_max.at("download"), Net::graph_max.at("upload")}) + " "
		+ join(array{Net::max_count.at("download")[0], Net::max_count.at("download")[1], Net::max_count.at("upload")[0], Net::max_count.at("upload")[1]}) + " ";
	for (size_t i = 0; i < Net::interfaces.size(); i++) out += (i ? "," : "") + Net::interfaces[i];
	if (&net == &Net::empty_net) return out + " empty";
	out += " [" + net.ipv4 + "] [" + net.ipv6 + "] " + std::to_string(net.connected);
	for (const char* dir : {"download", "upload"}) {
		const auto& st = net.stat.at(dir);
		out += string(" ") + dir + "=" + join(net.bandwidth.at(dir)) + ">" + join(array{st.speed, st.top, st.total, st.last, st.offset, st.rollover});
	}
	return out;
}

static void net_cases() {
	const vector<string> pool = {"lo0", "en0", "en1", "utun3", "awdl0", "bridge0"};
	const vector<string> ips4 = {"127.0.0.1", "192.168.1.20", "10.0.0.7", "198.51.100.107"};
	const vector<string> ips6 = {"::1", "fe80::1", "fe80::1122:3344:5566:7788", "2001:db8::42"};
	for (int n = 0; n < 120; n++) {
		Net::current_net.clear(); Net::interfaces.clear(); Net::selected_iface.clear(); Net::errors = 0;
		Net::graph_max = {{"download", 0}, {"upload", 0}}; Net::max_count = {{"download", {0, 0}}, {"upload", {0, 0}}};
		Net::rescale = true; Net::timestamp = 0;
		const bool net_auto = rnd(5) != 0, net_sync = rnd(2);
		const char* iface = pick({"", "", "", "en0", "utun3", "nope"});
		Config::bools["net_auto"] = net_auto; Config::bools["net_sync"] = net_sync; Config::strings["net_iface"] = iface;
		Net::width = 1 + rnd(6);
		std::map<string, array<uint64_t, 2>> counters;
		for (const auto& name : pool) counters[name] = {rnd(4) == 0 ? ~0ull - big(20) : big(36), big(34)};
		string in, out;
		const int steps = 3 + rnd(12);
		for (int s = 0; s < steps; s++) {
			ents.clear(); ifstat.clear();
			ifaddrs_fail = rnd(14) == 0;
			for (const auto& name : pool) {
				if (name != "lo0" and rnd(6) == 0) continue;
				const unsigned flags = IFF_UP | (rnd(4) ? IFF_RUNNING : 0);
				const int entries = 1 + rnd(4);
				for (int e = 0; e < entries; e++) {
					const int family = pick({"l", "l", "4", "6", "0"})[0];
					const int f = family == 'l' ? AF_LINK : family == '4' ? AF_INET : family == '6' ? AF_INET6 : 0;
					const string ip = f == AF_INET ? ips4[rnd(4)] : f == AF_INET6 ? ips6[rnd(4)] : "";
					ents.push_back({name, e == 0 ? flags : flags ^ (rnd(2) ? IFF_RUNNING : 0), f, ip});
				}
				auto& c = counters[name];
				for (auto& v : c) v = rnd(15) == 0 ? big(10) : v + (rnd(3) ? big(rnd(2) ? 14 : 24) : 0);
				if (rnd(9) != 0) ifstat.emplace_back(name, c[0], c[1]);
			}
			if (rnd(6) == 0) ifstat.emplace_back("ghost0", big(20), big(20));
			string zero;
			if (rnd(9) == 0 and not Net::selected_iface.empty() and Net::current_net.contains(Net::selected_iface)) {
				const uint64_t offset = big(rnd(2) ? 20 : 40);
				Net::current_net.at(Net::selected_iface).stat.at("download").offset = offset;
				zero = Net::selected_iface + ">" + std::to_string(offset);
			}

			in += (s ? "|" : "") + string(ifaddrs_fail ? "F" : "-") + "#";
			for (size_t i = 0; i < ents.size(); i++) in += (i ? ";" : "") + ents[i].name + ">" + std::to_string(ents[i].flags) + ">" + std::to_string(ents[i].family) + ">" + ents[i].ip;
			in += "#";
			for (size_t i = 0; i < ifstat.size(); i++) in += (i ? ";" : "") + std::get<0>(ifstat[i]) + ">" + std::to_string(std::get<1>(ifstat[i])) + ">" + std::to_string(std::get<2>(ifstat[i]));
			in += "#" + zero;

			Net::redraw = false;
			const auto& net = Net::collect();
			in += "#" + std::to_string(Net::timestamp);
			out += (s ? "|" : "") + shown(net);
			// a key, and the collect it asks for, on the same readings
			for (int k = rnd(3); k > 0 and Net::current_net.contains(Net::selected_iface); k--) {
				pause(1 + rnd(4));
				const string key = pick({"b", "n", "n", "y", "a", "z", "z"});
				Runner::asked = -1;
				Input::process(key);
				Net::redraw = false;
				const auto& after = Net::collect(Runner::asked);
				in += "|K#" + key + "#" + std::to_string(Net::timestamp);
				out += "|" + shown(after);
			}
			pause(1 + rnd(4));
		}
		printf("net\t%d %d %d\t%s\t%s\t%s\n", net_auto, net_sync, Net::width, iface, in.c_str(), out.c_str());
	}
}

int main() {
	Net::shown = true;
	mem_cases();
	net_cases();
}
