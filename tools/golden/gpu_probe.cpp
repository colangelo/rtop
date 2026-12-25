// Records what btop v1.4.8's own Gpu::collect makes of scripted readings on Apple silicon, as tests/golden/gpu.tsv.
// Linked by build.sh against btop's unmodified osx/btop_collect.cpp and btop_shared.cpp. The fakes below replace
// IOReport, the sensors, the memory statistics and the clock (rtop, Apache-2.0; original, not ported).
// A row: check_temp, width, the frequency table, memory size, then every update's readings, and what btop has after them.
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/IOKitLib.h>
#include <mach/mach.h>
#include <mach/mach_time.h>

#include <cstdio>
#include <cstring>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"check_temp", true}};
	std::unordered_map<std::string_view, string> strings;
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu { int width; }
namespace Gpu {
	int width;
	extern vector<gpu_info> gpus;
	namespace AppleSilicon { extern vector<uint32_t> gpu_freqs; bool init(); bool shutdown(); }
}

struct Reading {
	vector<std::pair<string, int64_t>> states;
	int64_t energy; string unit; uint64_t ms;
	vector<std::pair<string, double>> temps;
	array<uint32_t, 7> vm;  // active, inactive, wire, purgeable, speculative, compressor, external
};
static Reading now;
static vector<uint32_t> table;
static int64_t mem_size;
static uint64_t clock_ms;

// A channel is a CFNumber: 0 the gpu states, 1 the gpu's energy, 2 another energy channel, 3 other gpu states
static CFNumberRef number(int i) { return CFNumberCreate(nullptr, kCFNumberIntType, &i); }
static int index_of(CFTypeRef ref) { int i; CFNumberGetValue(static_cast<CFNumberRef>(ref), kCFNumberIntType, &i); return i; }
static CFStringRef text(const string& s) { return CFStringCreateWithCString(nullptr, s.c_str(), kCFStringEncodingUTF8); }
static CFDictionaryRef channels() {
	auto list = CFArrayCreateMutable(nullptr, 0, &kCFTypeArrayCallBacks);
	for (int i : {2, 0, 3, 1}) CFArrayAppendValue(list, number(i));
	auto out = CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	CFDictionarySetValue(out, CFSTR("IOReportChannels"), list);
	return out;
}
static const char* channel_names[4][3] = {{"GPU Stats", "GPU Performance States", "GPUPH"}, {"Energy Model", "", "GPU Energy"},
	{"Energy Model", "", "GPU SRAM Energy"}, {"GPU Stats", "GPU Performance States", "BSTGPUPH"}};

extern "C" {
CFDictionaryRef IOReportCopyChannelsInGroup(CFStringRef, CFStringRef, uint64_t, uint64_t, uint64_t) { return channels(); }
void IOReportMergeChannels(CFDictionaryRef, CFDictionaryRef, CFTypeRef) {}
CFTypeRef IOReportCreateSubscription(void*, CFMutableDictionaryRef, CFMutableDictionaryRef*, uint64_t, CFTypeRef) { return number(0); }
CFDictionaryRef IOReportCreateSamples(CFTypeRef, CFMutableDictionaryRef, CFTypeRef) { return channels(); }
CFDictionaryRef IOReportCreateSamplesDelta(CFDictionaryRef, CFDictionaryRef, CFTypeRef) { return channels(); }
CFStringRef IOReportChannelGetGroup(CFDictionaryRef item) { return text(channel_names[index_of(item)][0]); }
CFStringRef IOReportChannelGetSubGroup(CFDictionaryRef item) { return text(channel_names[index_of(item)][1]); }
CFStringRef IOReportChannelGetChannelName(CFDictionaryRef item) { return text(channel_names[index_of(item)][2]); }
CFStringRef IOReportChannelGetUnitLabel(CFDictionaryRef) { return text(now.unit); }
int64_t IOReportSimpleGetIntegerValue(CFDictionaryRef, int32_t) { return now.energy; }
int32_t IOReportStateGetCount(CFDictionaryRef) { return now.states.size(); }
CFStringRef IOReportStateGetNameForIndex(CFDictionaryRef, int32_t i) { return text(now.states[i].first); }
int64_t IOReportStateGetResidency(CFDictionaryRef, int32_t i) { return now.states[i].second; }

CFTypeRef IOHIDEventSystemClientCreate(CFAllocatorRef) { return number(0); }
int IOHIDEventSystemClientSetMatching(CFTypeRef, CFDictionaryRef) { return 0; }
CFArrayRef IOHIDEventSystemClientCopyServices(CFTypeRef) {
	auto list = CFArrayCreateMutable(nullptr, 0, &kCFTypeArrayCallBacks);
	for (int i = 0; i < static_cast<int>(now.temps.size()); i++) CFArrayAppendValue(list, number(i));
	return list;
}
CFStringRef IOHIDServiceClientCopyProperty(CFTypeRef sensor, CFStringRef) { return text(now.temps[index_of(sensor)].first); }
CFTypeRef IOHIDServiceClientCopyEvent(CFTypeRef sensor, int64_t, int32_t, int64_t) { return CFRetain(sensor); }
double IOHIDEventGetFloatValue(CFTypeRef event, int32_t) { return now.temps[index_of(event)].second; }

kern_return_t IOServiceGetMatchingServices(mach_port_t, CFDictionaryRef, io_iterator_t* iterator) { *iterator = 1; return KERN_SUCCESS; }
static int entries;
io_object_t IOIteratorNext(io_iterator_t) { return entries++ % 2 == 0 ? 2 : 0; }
kern_return_t IOObjectRelease(io_object_t) { return KERN_SUCCESS; }
kern_return_t IORegistryEntryGetName(io_registry_entry_t, io_name_t name) { strcpy(name, "pmgr"); return KERN_SUCCESS; }
kern_return_t IORegistryEntryCreateCFProperties(io_registry_entry_t, CFMutableDictionaryRef* out, CFAllocatorRef, IOOptionBits) {
	*out = CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
	CFDictionarySetValue(*out, CFSTR("voltage-states9"), CFDataCreate(nullptr, reinterpret_cast<const UInt8*>(table.data()), table.size() * 4));
	return KERN_SUCCESS;
}
kern_return_t host_page_size(host_t, vm_size_t* size) { *size = 16384; return KERN_SUCCESS; }
kern_return_t host_statistics64(host_t, host_flavor_t, host_info64_t info, mach_msg_type_number_t*) {
	auto* vm = reinterpret_cast<vm_statistics64_t>(info);
	memset(vm, 0, 38 * sizeof(integer_t));
	vm->active_count = now.vm[0]; vm->inactive_count = now.vm[1]; vm->wire_count = now.vm[2]; vm->purgeable_count = now.vm[3];
	vm->speculative_count = now.vm[4]; vm->compressor_page_count = now.vm[5]; vm->external_page_count = now.vm[6];
	return KERN_SUCCESS;
}
int sysctlbyname(const char* name, void* out, size_t* size, void*, size_t) {
	if (not strcmp(name, "hw.memsize")) { memcpy(out, &mem_size, 8); return 0; }
	if (not strcmp(name, "machdep.cpu.brand_string")) { strcpy(static_cast<char*>(out), "Apple M9"); *size = 9; return 0; }
	return -1;
}
kern_return_t mach_timebase_info(mach_timebase_info_t info) { info->numer = 125; info->denom = 3; return KERN_SUCCESS; }
uint64_t mach_absolute_time() { return clock_ms * 1000000 * 3 / 125 + 1; }
}

static uint32_t state = 20261227;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static const char* pick(std::initializer_list<const char*> list) { return *(list.begin() + rnd(list.size())); }
static string join(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + std::to_string(v); return out; }

static Reading make(const vector<string>& states) {
	Reading r;
	const int mode = rnd(6);  // 0: no time passed at all, 1: idle, 2: flat out
	for (size_t i = 0; i < states.size(); i++) {
		const bool idle = states[i][0] != 'P';
		r.states.emplace_back(states[i], mode == 0 or (mode == 1 and not idle) or (mode == 2 and idle) or rnd(3) == 0 ? 0 : rnd(5000000));
	}
	r.unit = pick({"nJ", "uJ", "mJ", "\xc2\xb5J", "J", "nJ"});
	r.energy = r.unit == "nJ" ? rnd(8000000) * 1000ll : r.unit == "mJ" ? rnd(40000) : r.unit == "J" ? rnd(40) : rnd(8000000) * 3ll;
	r.ms = rnd(12) == 0 ? 0 : 1 + rnd(3000);
	for (int i = rnd(5); i > 0; i--)
		r.temps.emplace_back(pick({"GPU MTR Temp Sensor1", "PMU TP3g", "PMU TP2", "PMU tdie4", "PMU TPg", "gas gauge battery"}), rnd(8) == 0 ? -3.5 + rnd(2) * 160 : 20 + rnd(90000) / 1000.0);
	for (auto& v : r.vm) v = rnd(900000);
	if (rnd(10) == 0) r.vm[6] = 4000000;  // more external pages than all others: below zero
	return r;
}

static string show(const Reading& r) {
	string out;
	for (const auto& [name, residency] : r.states) out += name + "=" + std::to_string(residency) + ";";
	out += "|" + std::to_string(r.energy) + "|" + r.unit + "|" + std::to_string(r.ms) + "|";
	for (const auto& [name, temp] : r.temps) { char b[80]; snprintf(b, sizeof b, "%s=%.17g;", name.c_str(), temp); out += b; }
	return out + "|" + join(r.vm);
}

int main() {
	for (int n = 0; n < 250; n++) {
		Config::bools["check_temp"] = rnd(5) != 0;
		const int widths[4] = {0, 3, 41, 9};
		const int width = widths[rnd(4)], updates = n < 4 ? 60 : 1 + rnd(8);
		table.clear();
		for (int i = rnd(6) == 0 ? 0 : 1 + rnd(8); i > 0; i--) { table.push_back(rnd(5) == 0 ? 0 : rnd(1700) * 1000000u + rnd(1000000)); table.push_back(rnd(1000)); }
		if (rnd(8) == 0) table.push_back(77);  // half a pair
		mem_size = static_cast<int64_t>(1 + rnd(128)) << 30;
		vector<string> states;
		for (int i = rnd(3); i > 0; i--) states.push_back(pick({"OFF", "IDLE", "DOWN"}));
		for (int i = 1, count = rnd(10); i <= count; i++) states.push_back("P" + std::to_string(i));

		Gpu::gpus.clear(); Gpu::gpu_names.clear(); Gpu::gpu_pwr_total_max = 0; Gpu::AppleSilicon::gpu_freqs.clear(); entries = 0;
		for (auto& [_, history] : Gpu::shared_gpu_percent) history.clear();
		string in;
		Gpu::width = width;
		now = make(states); clock_ms = 1000 + rnd(100000);
		// between the first sample and the first collect no time passes here, in btop and in rtop's replay
		now.ms = 0;
		in = show(now);
		if (not Gpu::AppleSilicon::init()) { puts("init failed"); return 1; }
		for (int u = 0; u < updates; u++) { now = make(states); clock_ms += now.ms; in += "/" + show(now); Gpu::collect(false); }
		const auto& g = Gpu::gpus[0];
		const auto& p = g.gpu_percent;
		printf("%d\t%d\t%s\t%lld\t%s\t%s;clock=%d,%u;pwr=%lld,%lld;mem=%lld,%lld;totals=%s;vram=%s;power=%s;util=%s;temp=%s;average=%s;vram_total=%s;pwr_total=%s\n",
			Config::bools["check_temp"], width, join(table).c_str(), mem_size, in.c_str(),
			Gpu::gpu_names[0].c_str(), g.supported_functions.gpu_clock, g.supported_functions.gpu_clock ? g.gpu_clock_speed : 0, g.pwr_usage, g.pwr_max_usage,
			g.mem_total, g.mem_used, join(p.at("gpu-totals")).c_str(), join(p.at("gpu-vram-totals")).c_str(), join(p.at("gpu-pwr-totals")).c_str(),
			join(g.mem_utilization_percent).c_str(), join(g.temp).c_str(), join(Gpu::shared_gpu_percent.at("gpu-average")).c_str(),
			join(Gpu::shared_gpu_percent.at("gpu-vram-total")).c_str(), join(Gpu::shared_gpu_percent.at("gpu-pwr-total")).c_str());
		Gpu::AppleSilicon::shutdown();
	}
}
