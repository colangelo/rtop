// Prints what btop v1.4.8's own cpu collector reads on this Mac, in the format of the `live` test in
// src/collect/macos.rs. Built and run by live_cpu.sh (rtop, Apache-2.0; original, not ported).
#include <chrono>
#include <cstdio>
#include <thread>
#include <unistd.h>
#include <sys/sysctl.h>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"show_cpu_freq", true}, {"check_temp", true}, {"show_battery", true}, {"show_coretemp", true}};
	std::unordered_map<std::string_view, string> strings {{"cpu_core_map", ""}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Shared { extern long physicalCoreCount; }
namespace Cpu {
	int width = 100;
	extern vector<long long> core_old_totals, core_old_idles;
	extern cpu_info current_cpu;
	extern bool cpu_temp_only;
	string get_cpuName();
	bool get_sensors();
	auto get_core_mapping() -> std::unordered_map<int, int>;
}

static string join(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + std::to_string(v); return out; }

int main() {
	// the cpu part of Shared::init, in its order
	Shared::coreCount = sysconf(_SC_NPROCESSORS_ONLN);
	size_t size = sizeof(Shared::physicalCoreCount);
	sysctlbyname("hw.physicalcpu", &Shared::physicalCoreCount, &size, nullptr, 0);
	auto& cpu = Cpu::current_cpu;
	cpu.core_percent.resize(Shared::coreCount); cpu.temp.resize(Shared::coreCount + 1);
	Cpu::core_old_totals.assign(Shared::coreCount, 0); Cpu::core_old_idles.assign(Shared::coreCount, 0);
	Cpu::collect();
	Cpu::cpuName = Cpu::get_cpuName();
	Cpu::got_sensors = Cpu::get_sensors();
	const auto map = Cpu::get_core_mapping();
	string loads;
	const auto note_load = [&] {
		char text[64];
		snprintf(text, sizeof text, "%.2f %.2f %.2f;", cpu.load_avg[0], cpu.load_avg[1], cpu.load_avg[2]);
		loads += text;
	};
	note_load();
	for (int i = 0; i < 4; i++) { std::this_thread::sleep_for(std::chrono::seconds(1)); Cpu::collect(); note_load(); }

	vector<long long> sizes, temps, cores;
	for (const auto& t : cpu.temp) { sizes.push_back(t.size()); temps.push_back(t.back()); }
	for (const auto& c : cpu.core_percent) cores.push_back(c.back());
	printf("LIVE name %s\n", Cpu::cpuName.c_str());
	printf("LIVE cores %ld physical %ld\n", Shared::coreCount, Shared::physicalCoreCount);
	printf("LIVE hz [%s]\n", Cpu::cpuHz.c_str());
	printf("LIVE sensors %s temp_only %s temp_max %lld\n", Cpu::got_sensors ? "true" : "false", Cpu::cpu_temp_only ? "true" : "false", cpu.temp_max);
	printf("LIVE battery %s %d\n", Cpu::has_battery ? "true" : "false", std::get<0>(Cpu::current_bat));
	printf("LIVE map %zu\n", map.size());
	printf("LIVE sizes %s\n", join(sizes).c_str());
	printf("LIVE load %s\n", loads.c_str());
	printf("LIVE temp %s\n", join(temps).c_str());
	printf("LIVE total %s\n", join(cpu.cpu_percent.at("total")).c_str());
	printf("LIVE core %s\n", join(cores).c_str());
}
