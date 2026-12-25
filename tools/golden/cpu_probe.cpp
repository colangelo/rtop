// Records what btop v1.4.8's own macOS CPU collector makes of scripted readings, as tests/golden/cpu.tsv.
// Linked by build.sh against btop's unmodified osx/btop_collect.cpp, osx/sensors.cpp and btop_shared.cpp. The fakes
// below replace the system calls: this program's own definitions win over the libraries' (rtop, Apache-2.0; original).
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach.h>

#include <chrono>
#include <cstdio>
#include <thread>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"show_cpu_freq", false}, {"check_temp", false}, {"show_battery", false}, {"show_coretemp", true}};
	std::unordered_map<std::string_view, string> strings {{"cpu_core_map", ""}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu {
	int width;
	extern vector<long long> core_old_totals, core_old_idles;
	extern std::unordered_map<string, long long> cpu_old;
	extern cpu_info current_cpu;
	extern bool macM1, cpu_temp_only;
	void update_sensors();
	auto get_core_mapping() -> std::unordered_map<int, int>;
	class ThermalSensors { public: long long getSensors(std::vector<long long>& core_temps); };
}

using Ticks = vector<array<uint32_t, 4>>;  // user, nice, system, idle for each core
static Ticks ticks;
static vector<std::pair<string, double>> readings;

extern "C" {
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
// A sensor and its event are both a CFNumber: the index in readings
CFTypeRef IOHIDEventSystemClientCreate(CFAllocatorRef) { int i = 0; return CFNumberCreate(nullptr, kCFNumberIntType, &i); }
int IOHIDEventSystemClientSetMatching(CFTypeRef, CFDictionaryRef) { return 0; }
CFArrayRef IOHIDEventSystemClientCopyServices(CFTypeRef) {
	auto list = CFArrayCreateMutable(nullptr, 0, &kCFTypeArrayCallBacks);
	for (int i = 0; i < static_cast<int>(readings.size()); i++) CFArrayAppendValue(list, CFNumberCreate(nullptr, kCFNumberIntType, &i));
	return list;
}
static int index_of(CFTypeRef ref) { int i; CFNumberGetValue(static_cast<CFNumberRef>(ref), kCFNumberIntType, &i); return i; }
CFStringRef IOHIDServiceClientCopyProperty(CFTypeRef sensor, CFStringRef) { return CFStringCreateWithCString(nullptr, readings[index_of(sensor)].first.c_str(), kCFStringEncodingASCII); }
CFTypeRef IOHIDServiceClientCopyEvent(CFTypeRef sensor, int64_t, int32_t, int64_t) { return CFRetain(sensor); }
double IOHIDEventGetFloatValue(CFTypeRef event, int32_t) { return readings[index_of(event)].second; }
}

static uint32_t state = 20261225;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }

static string join(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + std::to_string(v); return out; }

static void load(int cores, int width, const vector<Ticks>& samples) {
	Cpu::current_cpu = {};
	Cpu::current_cpu.core_percent.resize(cores);
	Cpu::core_old_totals.assign(cores, 0); Cpu::core_old_idles.assign(cores, 0);
	for (auto& [_, old] : Cpu::cpu_old) old = 0;
	Cpu::width = width; Shared::coreCount = cores;
	string in;
	for (const auto& sample : samples) {
		ticks = sample;
		Cpu::collect();
		if (not in.empty()) in += "|";
		for (size_t i = 0; i < sample.size(); i++) in += (i ? ";" : "") + join(sample[i]);
	}
	string out;
	for (const char* field : {"total", "user", "nice", "system", "idle", "iowait"}) out += string(field) + "=" + join(Cpu::current_cpu.cpu_percent.at(field)) + ";";
	for (const auto& core : Cpu::current_cpu.core_percent) out += "core=" + join(core) + ";";
	printf("load\t%d\t%d\t%s\t%s\n", cores, width, in.c_str(), out.c_str());
}

static string show(const vector<std::pair<string, double>>& list) {
	string out;
	for (const auto& [name, temp] : list) { char b[80]; snprintf(b, sizeof b, "%s=%.17g;", name.c_str(), temp); out += b; }
	return out;
}

int main() {
	// ---- the names of btop's tests/cpu_names.cpp, and Apple's
	for (const char* name : {"AMD Ryzen AI 7 PRO 360 w/ Radeon 880M", "AMD Ryzen 7 PRO 4750G with Radeon Graphics", "AMD Ryzen Threadripper PRO 3975WX 32-Cores",
		"AMD Ryzen 7 5700X 8-Core Processor", "AMD EPYC 7543 32-Core Processor", "Intel(R) Pentium(R) III CPU family 1400MHz",
		"Intel(R) Pentium(R) CPU        P6200  @ 2.13GHz", "Intel(R) Core(TM) i7 CPU       Q 840  @ 1.87GHz", "Intel(R) Core(TM) i5-4570 CPU @ 3.20GHz",
		"Intel(R) Core(TM)2 Duo CPU     T7700  @ 2.40GHz", "12th Gen Intel(R) Core(TM) i5-12600", "Intel(R) Xeon(R) CPU E5-2690 v3 @ 2.60GHz",
		"Intel(R) Xeon(R) Silver 4410Y", "Intel(R) Xeon(R) Gold 6138 CPU @ 2.00GHz", "INTEL(R) XEON(R) GOLD 6548Y+", "Intel(R) Core(TM) i9-9980HK CPU @ 2.40GHz",
		"Apple M1", "Apple M4 Pro", "Apple M5 Max", "Apple processor", "VirtualApple @ 2.50GHz", ""})
		printf("trim_name\t%s\t%s\n", name, Cpu::trim_name(name).c_str());

	// ---- ticks to percentages: steady, idle (no ticks at all), a counter that wraps or falls, and full histories
	for (int n = 0; n < 60; n++) {
		const int cores = 1 + rnd(4), width = 1 + rnd(4), count = n < 3 ? 45 : 1 + rnd(7), mode = rnd(4);
		vector<Ticks> samples;
		Ticks now(cores);
		for (auto& core : now) for (auto& t : core) t = mode == 1 ? 4294967295u - rnd(300) : rnd(50000);
		for (int s = 0; s < count; s++) {
			samples.push_back(now);
			for (auto& core : now) {
				if (mode == 2 and rnd(3) == 0) continue;            // a core whose counters stood still
				for (int f = 0; f < 4; f++) core[f] += rnd(f == 1 ? 5 : 210);
				if (mode == 3 and rnd(4) == 0) core[rnd(4)] /= 2;  // a counter that falls
			}
		}
		load(cores, width, samples);
	}

	// ---- which sensors count, and their average
	const char* names[] = {"PMU tdie1", "PMU tdie2", "PMU tdie10", "PMU tdie3", "PMU tdie", "PMU tdev1", "pACC MTR Temp Sensor2", "eACC MTR Temp Sensor0",
		"pACC MTR Temp Sensor10", "SOC MTR Temp Sensor0", "SOC MTR Temp Sensor1", "gas gauge battery", "NAND CH0 temp"};
	for (int n = 0; n < 80; n++) {
		readings.clear();
		const int from = (n % 4 == 1) ? 6 : (n % 4 == 2) ? 9 : 0, many = rnd(12);
		for (int i = 0; i < many; i++) readings.emplace_back(names[from + rnd(13 - from)], rnd(12) == 0 ? -5.25 + rnd(3) * 78 : 20 + rnd(80000) / 1000.0);
		std::vector<long long> core_temps;
		const long long package = Cpu::ThermalSensors().getSensors(core_temps);
		printf("sensors\t%s\t%lld|%s\n", show(readings).c_str(), package, join(core_temps).c_str());
	}

	// ---- sensors to the cores' histories. Each update shows the reading taken at the update before it
	for (auto [cores, updates, coretemp] : vector<array<int, 3>> {{4, 3, 1}, {4, 3, 0}, {14, 2, 1}, {3, 23, 1}, {8, 1, 1}}) {
		Shared::coreCount = cores;
		Config::bools["show_coretemp"] = coretemp;
		Cpu::current_cpu = {}; Cpu::current_cpu.temp.resize(cores + 1); Cpu::macM1 = true;
		readings.clear();
		for (int i = 1; i <= 10; i++) readings.emplace_back("PMU tdie" + std::to_string(i), 30.5 + i * 4);
		Cpu::update_sensors();  // takes the first reading and shows the previous case's last one
		std::this_thread::sleep_for(std::chrono::milliseconds(20));
		for (auto& t : Cpu::current_cpu.temp) t.clear();
		for (int u = 0; u < updates; u++) { Cpu::update_sensors(); std::this_thread::sleep_for(std::chrono::milliseconds(20)); }
		string out;
		for (const auto& t : Cpu::current_cpu.temp) out += join(t) + ";";
		printf("history\t%d\t%d\t%d\t%s\t%s\n", cores, updates, coretemp, show(readings).c_str(), out.c_str());
	}

	// ---- the core map: cores the kernel reports, cores online, the user's own map
	for (auto [reported, online] : vector<array<int, 2>> {{4, 4}, {2, 4}, {3, 4}, {5, 4}, {2, 5}})
		for (const char* custom : {"", "0:1", "1:0", "3:0 2:0", "x:0 1:0", "1:0 x:0 2:0", "1:0:0 2:0", " 9:0", "2:-1", "+1:0x"}) {
			ticks.assign(reported, {});
			Shared::coreCount = online; Cpu::cpu_temp_only = false;
			Config::strings["cpu_core_map"] = custom;
			auto map = Cpu::get_core_mapping();
			string out;
			for (int i = -1; i < 12; i++) if (map.contains(i)) out += std::to_string(i) + ":" + std::to_string(map.at(i)) + ";";
			printf("core_map\t%d\t%d\t%s\t%s\n", reported, online, custom, out.c_str());
		}
}
