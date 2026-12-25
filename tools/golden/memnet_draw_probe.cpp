// Records what btop v1.4.8's own Mem::draw and Net::draw print for made-up machines and settings, as
// tests/golden/memnet_draw.tsv: the length and FNV-1a hash of every frame of each box, and the hash of the boxes' mouse
// buttons. `memnet_draw CASE STEP` prints
// that frame (mem, a line with the text NET, net, then the buttons) to look into a mismatch. Linked by build.sh against btop's
// unmodified btop_draw.cpp, btop_theme.cpp, btop_config.cpp and btop_tools.cpp. src/draw_memnet_golden.rs makes the
// same data from the same random numbers: keep both in step (rtop, Apache-2.0; original, not ported).
#include <cstdio>
#include <cstdlib>
#include <map>

#include "btop_config.hpp"
#include "btop_draw.hpp"
#include "btop_input.hpp"
#include "btop_log.hpp"
#include "btop_menu.hpp"
#include "btop_shared.hpp"
#include "btop_theme.hpp"
#include "btop_tools.hpp"

void clean_quit(int) { exit(1); }
namespace Global { atomic<bool> resized; string overlay, clock, exit_error_msg; }
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { Tools::atomic_waiting_lock active; atomic<bool> stopping, redraw; bool pause_output; }
namespace Menu { atomic<bool> active; bool redraw; }
namespace Input { std::unordered_map<string, Mouse_loc> mouse_mappings; }
namespace Shared { long coreCount; }
static uint64_t total_mem;
namespace Mem { bool has_swap; int disk_ios; uint64_t get_totalMem() { return total_mem; } }
namespace Net { string selected_iface; std::unordered_map<string, uint64_t> graph_max; }
#ifdef GPU_SUPPORT
namespace Gpu {
	std::unordered_map<string, deque<long long>> shared_gpu_percent;
	vector<string> gpu_names;
	vector<int> gpu_b_height_offsets;
}
#endif
namespace Cpu {
	bool got_sensors, cpu_temp_only, has_battery, supports_watts;
	string cpuName, cpuHz;
	string get_cpuHz() { return "2.4"; }
	vector<string> available_fields {"Auto", "total", "user", "nice", "system", "idle"};
	tuple<int, float, long, string> current_bat;
	std::optional<std::string> container_engine;
}
namespace Tools { double system_uptime() { return 0; } }

static uint32_t state = 20261228;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static const char* pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }
// a number of up to <bits> bits, from 16 bits at a time
static long long big(int bits) { uint64_t v = 0; for (int i = 0; i < bits; i += 16) v = (v << 16) | rnd(1 << 16); return bits >= 63 ? v & ((1ull << 62) - 1) : v & ((1ull << bits) - 1); }

static void grow(deque<long long>& history, int values, int bits, size_t max) {
	for (int i = 0; i < values; i++) {
		history.push_back(rnd(5) == 0 ? 0 : big(bits));
		if (history.size() > max) history.pop_front();
	}
}
static void grow_percent(deque<long long>& history, int values, size_t max) {
	for (int i = 0; i < values; i++) {
		history.push_back(rnd(4) == 0 ? (rnd(2) ? 100 : 0) : rnd(101));
		if (history.size() > max) history.pop_front();
	}
}
static uint64_t hash(const string& text) { uint64_t h = 14695981039346656037ull; for (unsigned char c : text) h = (h ^ c) * 1099511628211ull; return h; }

int main(int argc, char** argv) {
	const int want_case = argc > 2 ? atoi(argv[1]) : -1, want_step = argc > 2 ? atoi(argv[2]) : -1;
	const vector<string> mounts = {"/", "swap", "/System/Volumes/Data", "/Volumes/A", "/Volumes/A disk with a long name", "/dev", "/mnt"};
	const vector<string> names = {"root", "swap", "Data", "A", "A disk with a long name", "dev", "mnt"};
	for (int n = 0; n < 400; n++) {
		for (const char* key : {"show_swap", "swap_disk", "show_disks", "show_io_stat", "io_mode", "io_graph_combined", "mem_graphs", "rounded_corners",
				"truecolor", "mem_below_net", "proc_left", "swap_upload_download", "net_auto", "net_sync"})
			Config::bools[key] = rnd(2);
		Config::bools["tty_mode"] = rnd(8) == 0;
		Config::bools["base_10_sizes"] = rnd(4) == 0;
		Config::bools["lowcolor"] = not Config::bools["truecolor"];
		Config::strings["graph_symbol"] = pick({"braille", "block", "tty"});
		Config::strings["graph_symbol_mem"] = pick({"default", "default", "braille", "block", "tty"});
		Config::strings["graph_symbol_net"] = pick({"default", "default", "braille", "block", "tty"});
		Config::strings["color_theme"] = pick({"Default", "Default", "TTY"});
		Config::strings["base_10_bitrate"] = pick({"Auto", "True", "False"});
		Config::strings["io_graph_speeds"] = pick({"", "", "/:10 swap:5", "/Volumes/A:300 x:y /:abc /mnt:99999999999"});
		Config::ints["net_download"] = 1 + rnd(1000);
		Config::ints["net_upload"] = 1 + rnd(1000);
		const string boxes = pick({"cpu mem net proc", "mem net", "cpu mem net proc gpu0", "mem net proc", "cpu mem", "cpu net proc"});
		Config::strings["shown_boxes"] = boxes;
#ifdef GPU_SUPPORT
		const bool gpu = boxes.contains("gpu0");
		Gpu::gpu_names.assign(gpu, "Apple M4 Pro GPU"); Gpu::count = gpu; Gpu::gpu_b_height_offsets.assign(gpu, 7);
#endif
		const int sizes[7][2] = {{80, 24}, {80, 36}, {100, 30}, {120, 40}, {125, 49}, {160, 50}, {230, 71}};
		const int size = rnd(7);
		// btop draws no boxes in a terminal smaller than they need: grow it to that
		const auto min_size = Term::get_min_size(boxes);
		Term::width = std::max(sizes[size][0], min_size[0]); Term::height = std::max(sizes[size][1], min_size[1]);
		Shared::coreCount = 8; Cpu::cpuName = "M4 Pro"; Cpu::got_sensors = true; Cpu::has_battery = false;
		Mem::has_swap = rnd(3) != 0;
		Mem::disk_ios = rnd(5);
		total_mem = 1 + big(rnd(2) ? 37 : 30);

		Theme::setTheme();
		Draw::calcSizes();

		Mem::mem_info mem;
		for (const char* name : {"used", "available", "cached", "free", "swap_total", "swap_used", "swap_free"}) mem.stats[name] = big(rnd(2) ? 36 : 20);
		vector<bool> io(mounts.size());
		for (size_t i = 0; i < mounts.size(); i++) {
			if (rnd(3) == 0) continue;
			auto& d = mem.disks[mounts[i]];
			d.name = rnd(12) == 0 ? "" : names[i];
			d.total = big(rnd(2) ? 44 : 30); d.used = big(rnd(2) ? 44 : 30); d.free = big(rnd(2) ? 44 : 30);
			d.used_percent = rnd(101); d.free_percent = 100 - d.used_percent;
			io[i] = mounts[i] != "swap" and rnd(4) != 0;
		}
		for (const auto& mount : mounts) if (rnd(5) != 0) mem.disks_order.push_back(mount);
		if (rnd(6) == 0) mem.disks_order.push_back("/gone");

		Net::selected_iface = pick({"en0", "utun11", "bridge100", "averyverylongifname0"});
		Net::graph_max = {{"download", big(rnd(2) ? 30 : 14)}, {"upload", big(rnd(2) ? 30 : 14)}};
		Net::net_info net;
		net.ipv4 = pick({"", "192.168.1.20", "198.51.100.107"});
		net.ipv6 = pick({"", "fe80::1122:3344:5566:7788", "::1"});
		net.connected = rnd(4) != 0;
		const bool bandwidth = rnd(8) != 0;

		const size_t mem_max = Mem::width * 2, net_max = Net::width * 2;
		const int first = 1 + rnd(std::max(1, Mem::width * 2));
		for (int step = 0; step < 4; step++) {
			const bool redraw = step == 0, same = step == 3;
			if (not same) {
				const int more = redraw ? first : 1;
				for (const char* name : {"used", "available", "cached", "free", "swap_used", "swap_free"}) grow_percent(mem.percent[name], more, mem_max);
				for (size_t i = 0; i < mounts.size(); i++) {
					if (not io[i] or not mem.disks.contains(mounts[i])) continue;
					auto& d = mem.disks.at(mounts[i]);
					grow(d.io_read, more, rnd(2) ? 24 : 34, mem_max);
					grow(d.io_write, more, rnd(2) ? 24 : 34, mem_max);
					grow_percent(d.io_activity, more, mem_max);
				}
				for (const char* dir : {"download", "upload"}) {
					auto& st = net.stat[dir];
					st.speed = big(rnd(2) ? 16 : 32); st.top = big(34); st.total = big(rnd(2) ? 30 : 50); st.offset = rnd(5) == 0 ? big(10) : 0;
					if (bandwidth) grow(net.bandwidth[dir], more, rnd(2) ? 14 : 30, net_max);
				}
			}
			const string mem_out = Mem::shown ? Mem::draw(mem, redraw, same) : "";
			const string net_out = Net::shown ? Net::draw(net, redraw, same) : "";
			string mouse;
			for (const auto& [name, at] : std::map(Input::mouse_mappings.begin(), Input::mouse_mappings.end()))
				mouse += fmt::format("{} {} {} {} {}\n", name, at.line, at.col, at.height, at.width);
			if (want_case < 0)
				printf("%d\t%d\t%zu\t%016llx\t%zu\t%016llx\t%016llx\n", n, step, mem_out.size(), (unsigned long long)hash(mem_out), net_out.size(), (unsigned long long)hash(net_out), (unsigned long long)hash(mouse));
			else if (n == want_case and step == want_step)
				printf("%s\nNET\n%s\n%s", mem_out.c_str(), net_out.c_str(), mouse.c_str());
		}
	}
}
