// Records what btop v1.4.8's own Cpu::draw and Gpu::draw print for made-up machines and settings, as
// tests/golden/cpu_draw.tsv: the length and FNV-1a hash of every frame. `cpu_draw CASE STEP BOX` (cpu, gpu0, gpu1) prints
// that frame itself, to look into a mismatch.
// Linked by build.sh against btop's unmodified btop_draw.cpp, btop_theme.cpp, btop_config.cpp and btop_tools.cpp.
// src/draw.rs (mod cpu_golden) makes the same machines from the same random numbers: keep both in step
// (rtop, Apache-2.0; original, not ported).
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
namespace Global { atomic<bool> resized; string overlay, clock, exit_error_msg; }
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { Tools::atomic_waiting_lock active; atomic<bool> stopping, redraw; bool pause_output; }
namespace Menu { atomic<bool> active; bool redraw; }
namespace Input { std::unordered_map<string, Mouse_loc> mouse_mappings; }
namespace Shared { long coreCount; }
namespace Mem { bool has_swap = true; }
namespace Gpu {
	std::unordered_map<string, deque<long long>> shared_gpu_percent;
	vector<string> gpu_names;
	vector<int> gpu_b_height_offsets;
}
namespace Cpu {
	bool got_sensors, cpu_temp_only, has_battery, supports_watts;
	string cpuName, cpuHz;
	string get_cpuHz() { return "2.4"; }  // calcSizes asks once per run, so this cannot differ between cases
	vector<string> available_fields;
	tuple<int, float, long, string> current_bat;
	std::optional<std::string> container_engine;
}
namespace Tools { double system_uptime() { return 0; } }

static uint32_t state = 20261226;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static const char* pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }

static void grow(deque<long long>& history, int values, int top, size_t max) {
	for (int i = 0; i < values; i++) {
		history.push_back(rnd(4) == 0 ? (rnd(2) ? top : 0) : rnd(top + 1));
		if (history.size() > max) history.pop_front();
	}
}

int main(int argc, char** argv) {
	const int want_case = argc > 3 ? atoi(argv[1]) : -1, want_step = argc > 3 ? atoi(argv[2]) : -1;
	const string want_box = argc > 3 ? argv[3] : "";
	Config::bools["show_uptime"] = false;  // it reads the clock; the live comparison covers it
	for (int n = 0; n < 500; n++) {
		for (const char* key : {"cpu_single_graph", "cpu_bottom", "cpu_invert_lower", "show_cpu_freq", "show_battery", "show_battery_watts",
				"rounded_corners", "proc_left", "mem_below_net", "truecolor", "theme_background", "proc_tree"})
			Config::bools[key] = rnd(2);
		for (const char* key : {"check_temp", "show_coretemp"}) Config::bools[key] = rnd(4) != 0;
		Config::bools["tty_mode"] = rnd(8) == 0;
		Config::bools["lowcolor"] = not Config::bools["truecolor"];
		Config::strings["graph_symbol"] = pick({"braille", "block", "tty"});
		Config::strings["graph_symbol_cpu"] = pick({"default", "default", "braille", "block", "tty"});
		Config::strings["temp_scale"] = pick({"celsius", "celsius", "fahrenheit", "kelvin", "rankine"});
		Config::strings["graph_symbol_gpu"] = pick({"default", "default", "braille", "block", "tty"});
		Config::strings["cpu_graph_upper"] = pick({"Auto", "total", "user", "idle", "gpu-totals", "gpu-average"});
		Config::strings["cpu_graph_lower"] = pick({"Auto", "Auto", "user", "system", "nonsense", "gpu-totals", "gpu-vram-totals", "gpu-pwr-totals",
			"gpu-vram-total", "gpu-pwr-total"});
		Config::strings["show_gpu_info"] = pick({"Auto", "Auto", "On", "Off"});
		Config::bools["gpu_mirror_graph"] = rnd(2);
		Config::bools["base_10_sizes"] = rnd(4) == 0;
		Config::strings["color_theme"] = pick({"Default", "Default", "TTY"});
		Config::ints["update_ms"] = 100 * (1 + rnd(120));
		Config::ints["proc_selected"] = rnd(5) == 0;
		const int preset = rnd(3);
		if (preset == 0) Config::current_preset.reset(); else Config::current_preset = preset;

		// no gpu to three of them, each with a box of its own or without; half are like Apple's, half support a random part
		const int gpu_count = rnd(4);
		const string boxes = gpu_count == 0 ? pick({"cpu mem net proc", "cpu", "cpu proc", "cpu mem"})
			: gpu_count == 1 ? pick({"cpu mem net proc gpu0", "cpu gpu0", "cpu mem net proc", "cpu"})
			: pick({"cpu gpu0", "cpu gpu1", "cpu gpu1 gpu0", "cpu", "cpu proc gpu1"});
		Config::strings["shown_boxes"] = boxes;
		Gpu::count = gpu_count;
		Gpu::gpu_names.clear(); Gpu::gpu_b_height_offsets.clear();
		vector<Gpu::gpu_info> gpus(gpu_count);
		for (int i = 0; i < gpu_count; i++) {
			const bool apple = rnd(2);
			bool f[12];
			for (bool& flag : f) flag = rnd(4) != 0;
			auto& sup = gpus[i].supported_functions;
			if (apple) sup = {true, true, true, false, true, false, true, true, true, false, false, false};
			else sup = {f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8], f[9], f[10], f[11]};
			Gpu::gpu_names.push_back(vector<string> {"Apple M4 Pro GPU", "NVIDIA GeForce RTX 4090", "Radeon"}[i]);
			// as Shared::init does
			Gpu::gpu_b_height_offsets.push_back(sup.gpu_utilization + sup.pwr_usage + (sup.encoder_utilization or sup.decoder_utilization)
				+ (sup.mem_total or sup.mem_used) * (1 + 2*(sup.mem_total and sup.mem_used) + 2*sup.mem_utilization));
		}
		for (const char* field : {"gpu-average", "gpu-vram-total", "gpu-pwr-total"}) Gpu::shared_gpu_percent[field] = {};
		Cpu::available_fields = {"Auto", "total", "user", "nice", "system", "idle"};
		if (gpu_count > 0)
			for (const char* field : {"gpu-totals", "gpu-vram-totals", "gpu-pwr-totals", "gpu-average", "gpu-vram-total", "gpu-pwr-total"})
				Cpu::available_fields.push_back(field);
		const int size = rnd(6);
		const int sizes[6][2] = {{80, 36}, {90, 40}, {120, 40}, {125, 49}, {160, 50}, {230, 71}};
		Term::width = sizes[size][0]; Term::height = sizes[size][1];

		const int core_counts[9] = {1, 2, 4, 8, 14, 18, 24, 64, 128};
		const int cores = core_counts[rnd(9)];
		Shared::coreCount = cores;
		Cpu::cpuName = pick({"M4 Pro", "i9-9980HK", "Ryzen Threadripper PRO 3975WX", ""});
		Cpu::cpuHz = pick({"", "", "2.4"});
		Cpu::got_sensors = rnd(4) != 0;
		Cpu::cpu_temp_only = rnd(5) == 0;
		Cpu::has_battery = rnd(2);

		Theme::setTheme();
		Draw::calcSizes();

		Cpu::cpu_info cpu;
		cpu.core_percent.resize(cores); cpu.temp.resize(cores + 1);
		cpu.temp_max = rnd(6) == 0 ? 0 : 95;
		const auto show = [&](int step, const string& box, const string& out) {
			uint64_t hash = 14695981039346656037ull;
			for (unsigned char c : out) hash = (hash ^ c) * 1099511628211ull;
			if (want_case < 0) printf("%d\t%d\t%s\t%zu\t%016llx\n", n, step, box.c_str(), out.size(), static_cast<unsigned long long>(hash));
			else if (n == want_case and step == want_step and box == want_box) fputs(out.c_str(), stdout);
		};
		const int first = 1 + rnd(Cpu::width * 2);
		for (int step = 0; step < 4; step++) {
			const bool redraw = step == 0, same = step == 3;  // new boxes, two updates, and a frame with nothing new
			if (not same) {
				const int more = redraw ? first : 1;
				for (const char* field : {"total", "user", "nice", "system", "idle"}) grow(cpu.cpu_percent[field], more, 100, Cpu::width * 2);
				for (auto& core : cpu.core_percent) grow(core, std::min(more, 40), 100, 40);
				const bool core_temps = not Cpu::cpu_temp_only;
				for (int i = 0; i <= (core_temps ? cores : 0); i++) grow(cpu.temp[i], std::min(more, 20), 110, 20);
				for (auto& load : cpu.load_avg) load = rnd(30000) / 100.0;
				const int percent = rnd(4) == 0 ? 100 : rnd(100);
				const float watts = rnd(2) ? -1 : rnd(6000) / 100.0;
				const long seconds = rnd(2) ? -1 : rnd(100000);
				Cpu::current_bat = {percent, watts, seconds, pick({"charging", "discharging", "full", "unknown"})};
				for (auto& g : gpus) {
					for (const char* field : {"gpu-totals", "gpu-vram-totals", "gpu-pwr-totals"}) grow(g.gpu_percent[field], more, 100, 500);
					grow(g.temp, std::min(more, 20), 120, 18);
					grow(g.mem_utilization_percent, more, 100, 500);
					g.gpu_clock_speed = rnd(3000);
					g.mem_clock_speed = rnd(12000);
					const int most[3] = {9000, 99000, 400000};
					g.pwr_usage = rnd(most[rnd(3)]);
					g.pwr_state = rnd(33);
					g.mem_total = static_cast<long long>(1 + rnd(131072)) << 20;
					g.mem_used = rnd(1000000) * 131072ll;
					g.pcie_tx = rnd(4000000) - 20000;
					g.pcie_rx = rnd(4000000) - 20000;
					g.encoder_utilization = rnd(101);
					g.decoder_utilization = rnd(101);
				}
				for (const char* field : {"gpu-average", "gpu-vram-total", "gpu-pwr-total"}) grow(Gpu::shared_gpu_percent[field], more, 100, 500);
			}
			show(step, "cpu", Cpu::draw(cpu, gpus, redraw, same));
			for (size_t i = 0; i < Gpu::shown_panels.size(); i++)
				show(step, "gpu" + std::to_string(Gpu::shown_panels[i]), Gpu::draw(gpus[Gpu::shown_panels[i]], i, redraw, same));
		}
		// the last 100 cases end with a run that collects no gpus, as after a key: first without and then with new boxes
		if (n >= 400 and gpu_count > 0)
			for (const auto& [step, redraw] : {std::pair {4, false}, {5, true}}) show(step, "cpu", Cpu::draw(cpu, {}, redraw, true));
	}
}
