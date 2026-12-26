// Records what btop v1.4.8's own Linux gpu collectors make of scripted cards, as tests/golden/gpu_linux.tsv. Linked by
// linux.sh against btop's unmodified linux/btop_collect.cpp (with GPU_SUPPORT) and its Intel files; the libraries of
// NVIDIA and ROCm are the stubs of tools/linux/gpustub, which dlopen is led to (ld's --wrap). The sysfs cards and what
// the i915 driver has in /sys are real files below a /sys of its own, so it runs only in a throwaway container with
// CAP_SYS_ADMIN. The i915's counters are answered in syscall and read.
// The first line has the names of the graph fields. A row: shown_gpus, then what each step has ("KEY VALUES" lines, as
// gpustub.c and the sysfs cards read them; only those that changed, and a key alone for one that is gone) with its
// settings, then what btop holds after it.
// src/collect/linux_gpu/tests.rs replays the rows. Every case runs in a child process of its own.
// (rtop, Apache-2.0; original, not ported)
#include <dlfcn.h>
#include <fcntl.h>
#include <linux/perf_event.h>
#include <sys/mount.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#include <cerrno>
#include <cstdarg>
#include <cstdio>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <map>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"
#include "btop_tools.hpp"

namespace fs = std::filesystem;

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"check_temp", true}, {"nvml_measure_pcie_speeds", true}, {"rsmi_measure_pcie_speeds", true}};
	std::unordered_map<std::string_view, string> strings {{"shown_gpus", "nvidia amd"}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu { int width = 100; }
namespace Mem { int width = 20; bool redraw; }
namespace Net { int width = 20; bool redraw; }
namespace Gpu {
	int width = 0, count = 0;
	extern vector<gpu_info> gpus;
	namespace Nvml { bool init(); bool shutdown(); }
	namespace Rsmi { bool init(); bool shutdown(); }
	namespace Asysfs { bool init(); bool shutdown(); }
	namespace Intel { bool init(); bool shutdown(); }
}

static uint32_t state;
static uint32_t rnd(uint32_t below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static bool one_in(uint32_t n) { return rnd(n) == 0; }
static uint64_t big(int bits) { uint64_t v = 0; for (int i = 0; i < bits; i += 16) v = (v << 16) | rnd(1 << 16); return bits >= 64 ? v : v & ((1ull << bits) - 1); }
static string num(auto v) { return std::to_string(v); }

static string stubs, rsmi_stub;  // which of ROCm's two this case has
static bool has_nvml, has_rsmi;
extern "C" void* __real_dlopen(const char*, int);
extern "C" void* __wrap_dlopen(const char* name, int flags) {
	const string wanted = name ? name : "";
	if (wanted.contains("nvidia-ml") and has_nvml) return __real_dlopen((stubs + "/nvml.so").c_str(), flags);
	if (wanted.contains("rocm_smi64") and has_rsmi) return __real_dlopen((stubs + "/" + rsmi_stub).c_str(), flags);
	return nullptr;
}

using World = std::map<string, string>;  // KEY -> VALUES; "drm/..." are files of /sys/class/drm, "sys/..." of /sys
static World w;

// ---- the kernel's counters: "perf.KIND.CONFIG VALUE", "perf.time NS", "perf.error ERRNO" for every one, "perf.cpu N"
struct Opened { string key; int leader; };
static std::map<int, Opened> counters;
static uint64_t of(const string& key, uint64_t otherwise) { const auto it = w.find(key); return it == w.end() ? otherwise : std::stoull(it->second); }
extern "C" long __real_syscall(long, ...);
extern "C" ssize_t __real_read(int, void*, size_t);
extern "C" long __wrap_syscall(long number, ...) {
	va_list args; va_start(args, number);
	long a[6]; for (long& v : a) v = va_arg(args, long);
	va_end(args);
	if (number != SYS_perf_event_open) return __real_syscall(number, a[0], a[1], a[2], a[3], a[4], a[5]);
	const auto* attr = reinterpret_cast<const perf_event_attr*>(a[0]);
	const int cpu = static_cast<int>(a[2]), leader = static_cast<int>(a[3]);
	const string key = fmt::format("perf.{}.{:x}", static_cast<uint32_t>(attr->type), static_cast<uint64_t>(attr->config));
	if (w.contains("perf.error")) { errno = of("perf.error", 0); return -1; }
	if (cpu != static_cast<int>(of("perf.cpu", 0))) { errno = EINVAL; return -1; }
	if (not w.contains(key)) { errno = ENOENT; return -1; }
	const int fd = open("/dev/null", O_RDONLY);
	counters[fd] = {key, leader};
	return fd;
}
extern "C" ssize_t __wrap_read(int fd, void* to, size_t size) {
	if (not counters.contains(fd)) return __real_read(fd, to, size);
	vector<uint64_t> values {0, of("perf.time", 0), of(counters[fd].key, 0)};
	for (const auto& [other, counter] : counters) if (counter.leader == fd) values.push_back(of(counter.key, 0));
	values[0] = values.size() - 2;
	if (size < values.size() * 8) { errno = ENOSPC; return -1; }
	memcpy(to, values.data(), values.size() * 8);
	return values.size() * 8;
}

// One number per line of the machine: a function that fails is one that is not there
static void readings(int nvidia, int amd, const vector<string>& cards) {
	std::erase_if(w, [](const auto& line) { return (line.first.starts_with("nvml.") or line.first.starts_with("rsmi.")) and not line.first.ends_with(".count") and line.first != "rsmi.version"; });
	const auto put = [](const string& key, const string& value) { if (not one_in(11)) w[key] = value; };
	if (one_in(6)) w["nvml.-1.encoder"] = num(rnd(100));  // asked of a card without a handle
	for (int i = 0; i < nvidia; i++) {
		const string card = "nvml." + num(i) + ".";
		const uint32_t busy = one_in(20) ? 4000000000u : rnd(101), memory_busy = rnd(101);
		const char* names[] = {"NVIDIA GeForce RTX 4090", "Quadro(R) P2000 (TM)", "Nvidia NVIDIA", "Tesla T4", " x  "};
		put(card + "handle", "1"); put(card + "name", names[rnd(5)]);
		put(card + "limit", num(one_in(12) ? 0 : 60000 + rnd(400000))); put(card + "maxtemp", num(80 + rnd(30)));
		put(card + "busy", num(busy) + " " + num(memory_busy)); put(card + "clock", num(rnd(3000))); put(card + "memclock", num(rnd(12000)));
		put(card + "power", num(one_in(5) ? rnd(900000) : rnd(200000))); put(card + "state", num(one_in(9) ? 4294967295u : rnd(33)));
		put(card + "temp", num(rnd(110)));
		const uint64_t total = one_in(12) ? 0 : big(36), used = one_in(6) ? big(37) : total ? big(36) % total : 0;
		put(card + "memory", num(total) + " " + num(used));
		put(card + "tx", num(rnd(4000000))); put(card + "rx", num(rnd(4000000))); put(card + "encoder", num(rnd(101))); put(card + "decoder", num(rnd(101)));
	}
	for (int i = 0; i < amd; i++) {
		const string card = "rsmi." + num(i) + ".";
		const auto clocks = [] {
			const int count = 1 + rnd(9), lie = rnd(12);
			string list = num(lie == 0 ? 0 : lie == 1 ? 40 : count) + " " + num(rnd(lie == 2 ? 12 : count));
			for (int n = 0; n < count; n++) list += " " + num(one_in(30) ? big(64) : big(32));
			return list;
		};
		const char* names[] = {"Radeon RX 7900 XTX", "0x744c", "AMD Radeon(TM) Graphics"};
		put(card + "name", names[rnd(3)]); put(card + "cap", num(one_in(12) ? 0 : 50000000 + big(28)));
		put(card + "maxtemp", num(90000 + rnd(20000))); put(card + "busy", num(rnd(101))); put(card + "membusy", num(rnd(101)));
		const string clock = clocks(); put(card + "clock", clock); const string memory_clock = clocks(); put(card + "memclock", memory_clock);
		put(card + "power", num(one_in(9) ? big(64) : big(28))); put(card + "temp", one_in(9) ? "-" + num(rnd(9000)) : num(rnd(110000)));
		const uint64_t total = one_in(12) ? 0 : big(36);
		put(card + "total", num(total)); put(card + "used", num(one_in(6) ? big(37) : total ? big(36) % total : 0));
		const uint64_t tx = big(40), rx = one_in(20) ? big(64) : big(40); put(card + "pcie", num(tx) + " " + num(rx));
	}
	for (const auto& card : cards) for (auto& [path, value] : w) {
		if (not path.starts_with("drm/" + card + "/device/")) continue;
		const string file = path.substr(path.rfind('/') + 1);
		if (file == "vendor" or file == "device" or file == "driver") continue;
		if (one_in(25)) { value = one_in(2) ? "" : "nonsense"; continue; }
		value = file == "gpu_busy_percent" ? num(rnd(105)) : file == "temp1_input" ? num(static_cast<int>(rnd(110000)) - 4000)
			: file == "freq1_input" ? num(big(32)) : file == "mem_info_vram_total" ? num(one_in(9) ? 0 : big(36))
			: file == "mem_info_vram_used" ? num(big(35)) : num(one_in(9) ? 0 : big(28));
	}
}

// What the i915's counters say after another <time>
static void count_on(uint64_t time) {
	for (auto& [key, value] : w) {
		if (not key.starts_with("perf.") or key == "perf.error" or key == "perf.cpu") continue;
		uint64_t more = time;
		if (key != "perf.time") {
			const uint64_t config = std::stoull(key.substr(key.rfind('.') + 1), nullptr, 16);
			const double seconds = time / 1e9;
			if (key.starts_with("perf.7.")) more = seconds * rnd(40) / 2.3283064365386962890625e-10;  // energy
			else if (config < 0x100000) more = one_in(4) ? 0 : time / 100 * rnd(one_in(5) ? 130 : 100);  // busy
			else more = seconds * rnd(2600);  // MHz, and whatever else
		}
		value = num(std::stoull(value) + more);
	}
}

// The i915 of this case: its files and its counters
static void make_i915() {
	const string kind = num(10 + rnd(20)), events = "sys/devices/i915/events/", perf = "perf." + kind + ".";
	w["sys/bus/event_source/devices/i915/type"] = kind;
	const std::pair<const char*, uint64_t> engines[] = {{"rcs0", 0}, {"bcs0", 0x1000}, {"vcs0", 0x2000}, {"vcs1", 0x2010}, {"vecs0", 0x3000}, {"ccs0", 0x4000}};
	for (const auto& [name, config] : engines) {
		if (one_in(4)) continue;
		int sample = 0;
		for (const char* what : {"-busy", "-wait", "-sema"}) {
			w[events + name + what] = fmt::format("config=0x{:x}", config + sample);
			if (not one_in(12)) w[fmt::format("{}{:x}", perf, config + sample)] = num(big(40));
			sample++;
		}
	}
	w[events + "actual-frequency"] = "config=0x100000"; w[events + "rcs0-busy.unit"] = "ns";
	if (one_in(6)) w[events + "zzz9-busy"] = "config=0x100007";  // none of an engine
	if (one_in(15)) w[events + "odd0-busy"] = "nothing";  // btop then sees no gpu
	const int gts = 1 + rnd(2);
	for (uint64_t gt = 0; gt < static_cast<uint64_t>(gts); gt++)
		for (uint64_t what = 0; what < 4; what++) if ((what == 2 and not one_in(25)) or (what != 2 and not one_in(10))) w[fmt::format("{}{:x}", perf, (gt << 60) | (0x100000 + what))] = num(big(40));
	w["perf.time"] = num(1000000 + big(44));
	if (one_in(12)) w["perf.error"] = num(one_in(2) ? EACCES : ENODEV);
	if (one_in(4)) w["perf.cpu"] = "1";
	if (not one_in(4)) {
		const string power = "sys/devices/power/";
		w[power + "type"] = "7"; w[power + "events/energy-gpu"] = "event=0x04"; w[power + "events/energy-pkg"] = "event=0x02";
		for (const char* of : {"energy-gpu", "energy-pkg"}) { w[power + "events/" + of + ".scale"] = one_in(9) ? "0" : "2.3283064365386962890625e-10"; w[power + "events/" + of + ".unit"] = "Joules"; }
		if (one_in(9)) w.erase(power + "events/energy-gpu.unit");
		if (not one_in(9)) w["perf.7.4"] = num(big(40));
		w["perf.7.2"] = num(big(40));
	}
}

static void write(const string& stub) {
	std::ofstream(stub + ".new") << [&] { string all; for (const auto& [key, value] : w) if (key.starts_with("nvml.") or key.starts_with("rsmi.")) all += key + " " + value + "\n"; return all; }();
	fs::rename(stub + ".new", stub);
	for (const auto& [path, value] : w) {
		if (not path.starts_with("drm/") and not path.starts_with("sys/")) continue;
		const fs::path file = (path.starts_with("sys/") ? "/" : "/sys/class/") + path;
		fs::create_directories(file.parent_path());
		if (path.ends_with("/driver")) { if (not fs::is_symlink(file)) fs::create_symlink("../../bus/pci/drivers/" + value, file); }
		else std::ofstream(file) << value << "\n";
	}
}

static string joined(const auto& values) { string out; for (const auto& v : values) out += (out.empty() ? "" : ",") + num(v); return out; }

static string show() {
	string out;
	for (size_t i = 0; i < Gpu::gpus.size(); i++) {
		const auto& g = Gpu::gpus[i]; const auto& s = g.supported_functions;
		out += Gpu::gpu_names.at(i) + "|";
		for (bool on : {s.gpu_utilization, s.mem_utilization, s.gpu_clock, s.mem_clock, s.pwr_usage, s.pwr_state, s.temp_info, s.mem_total, s.mem_used,
				s.pcie_txrx, s.encoder_utilization, s.decoder_utilization}) out += on ? '1' : '0';
		out += "|" + joined(vector<long long> {g.gpu_clock_speed, g.pwr_usage, g.pwr_max_usage, g.pwr_state, g.temp_max, g.mem_total, g.mem_used,
			g.mem_clock_speed, g.pcie_tx, g.pcie_rx, g.encoder_utilization, g.decoder_utilization});
		out += "|" + joined(g.gpu_percent.at("gpu-totals")) + "|" + joined(g.gpu_percent.at("gpu-vram-totals")) + "|" + joined(g.gpu_percent.at("gpu-pwr-totals"))
			+ "|" + joined(g.temp) + "|" + joined(g.mem_utilization_percent) + ";";
	}
	return out + num(Gpu::gpu_pwr_total_max) + "|" + joined(Gpu::shared_gpu_percent.at("gpu-average")) + "|" + joined(Gpu::shared_gpu_percent.at("gpu-vram-total"))
		+ "|" + joined(Gpu::shared_gpu_percent.at("gpu-pwr-total"));
}

static void run(int n, const string& work) {
	state = 20261226 + n * 7919;
	const string stub = work + "/stub", log = work + "/log";
	setenv("GPU_STUB", stub.c_str(), 1); setenv("GPU_STUB_LOG", log.c_str(), 1);
	std::ofstream(log).close();
	const int mix = n % 6;  // each source alone, then all together
	const int nvidia = mix == 0 ? 1 + rnd(3) : mix == 4 or mix == 5 ? rnd(3) : 0, amd = mix == 1 ? 1 + rnd(2) : mix == 4 or mix == 5 ? rnd(2) : 0, files = mix == 2 ? 1 + rnd(3) : mix == 4 or mix == 5 ? rnd(3) : 0;
	const bool intel = mix == 3 or (mix >= 4 and one_in(2));
	has_nvml = nvidia > 0 or one_in(4); has_rsmi = amd > 0 or one_in(4);
	const bool is_v5 = rnd(2); rsmi_stub = is_v5 ? "rsmi5.so" : "rsmi6.so";
	w.clear();
	if (has_nvml and not one_in(20)) w["nvml.count"] = num(nvidia);
	if (has_rsmi and not one_in(20)) w["rsmi.count"] = num(amd);
	if (has_rsmi) w["rsmi.version"] = is_v5 ? "5" : "6";
	vector<string> cards;
	for (int i = 0; i < files; i++) {
		const string card = "card" + num(i * 3 + rnd(3)), dir = "drm/" + card + "/device/", hwmon = dir + "hwmon/hwmon" + num(rnd(9)) + "/";
		cards.push_back(card);
		w[dir + "vendor"] = one_in(8) ? "0x8087" : "0x1002"; w[dir + "driver"] = one_in(8) ? "radeon" : "amdgpu";
		const char* ids[] = {"0x744c", "0x150e", "0x1", "nothing", "0xfffffffff", "010", ""};
		w[dir + "device"] = ids[rnd(7)];
		if (not one_in(4)) w[dir + "gpu_busy_percent"] = "";
		if (not one_in(4)) { w[dir + "mem_info_vram_total"] = ""; if (not one_in(5)) w[dir + "mem_info_vram_used"] = ""; }
		for (const char* file : {"temp1_input", "freq1_input", "power1_average", "power1_input"}) if (not one_in(3)) w[hwmon + file] = "";
		if (one_in(3)) w["drm/" + card + "-DP-1/device/vendor"] = "0x1002";
	}
	if (intel) {
		const char* ids[] = {"0x5912", "0x3e9b", "0x46a6", "0x56a0", "0x0166", "0xffff", "nothing", ""};
		w["drm/card9/device/vendor"] = "0x8086"; w["drm/card9/device/device"] = ids[rnd(8)];
		if (not one_in(12)) make_i915();
	}
	const char* shown[] = {"nvidia amd intel apple", "nvidia amd", "amd", "nvidia", ""};
	Config::strings["shown_gpus"] = shown[one_in(4) ? rnd(5) : 0];
	string steps, results;
	World before;
	const int count = 2 + rnd(14);
	for (int step = 0; step <= count; step++) {
		if (step == 0 or not one_in(6)) readings(nvidia, amd, cards);
		if (step > 0) count_on(one_in(40) ? 0 : 1000 + rnd(one_in(3) ? 2000000000 : 200000000));
		write(stub);
		for (const char* key : {"check_temp", "nvml_measure_pcie_speeds", "rsmi_measure_pcie_speeds"}) if (step == 0 or one_in(5)) Config::bools[key] = not one_in(3);
		if (one_in(4)) Gpu::width = one_in(4) ? 0 : 1 + rnd(12);
		steps += (step ? "\u2016" : "") + num(int(Config::bools["check_temp"])) + num(int(Config::bools["nvml_measure_pcie_speeds"]))
			+ num(int(Config::bools["rsmi_measure_pcie_speeds"])) + " " + num(Gpu::width);
		for (const auto& [key, _] : before) if (not w.contains(key)) steps += "\u00a6" + key;
		for (const auto& [key, value] : w) if (const auto old = before.find(key); old == before.end() or old->second != value) steps += "\u00a6" + key + " " + value;
		before = w;
		if (step == 0) {  // btop's Shared::init; the first step's shown cards decide the order of the directory
			string order;
			for (const auto& entry : fs::directory_iterator("/sys/class/drm")) order += "\u00a6order " + entry.path().filename().string();
			steps += order;
			const auto shown_gpus = Config::getS("shown_gpus");
			if (shown_gpus.contains("nvidia")) Gpu::Nvml::init();
			if (shown_gpus.contains("amd")) { Gpu::Rsmi::init(); Gpu::Asysfs::init(); }
			if (shown_gpus.contains("intel")) Gpu::Intel::init();
		}
		else if (not Gpu::gpus.empty()) Gpu::collect(false);
		results += (step ? "\u2016" : "") + show();
	}
	Gpu::Nvml::shutdown(); Gpu::Rsmi::shutdown(); Gpu::Asysfs::shutdown(); Gpu::Intel::shutdown();
	std::ifstream calls(log); string call, all;
	while (std::getline(calls, call)) all += (all.empty() ? "" : ",") + call;
	printf("%s\t%d%d\t%s\t%s\t%s\n", Config::strings["shown_gpus"].c_str(), has_nvml, has_rsmi, steps.c_str(), results.c_str(), all.c_str());
}

int main(int argc, char** argv) {
	if (argc != 3) return 2;
	stubs = argv[1];
	const string work = argv[2];
	string fields;  // the order in which btop's Shared::init lists them, which is that of this library's hash map
	for (const auto& [key, _] : Gpu::gpu_info{}.gpu_percent) fields += (fields.empty() ? "" : " ") + key;
	for (const auto& [key, _] : Gpu::shared_gpu_percent) fields += " " + key;
	printf("fields\t%s\n", fields.c_str());
	for (int n = 0; n < 240; n++) {
		fflush(stdout);
		const pid_t child = fork();
		if (child == 0) {
			if (mount("tmpfs", "/sys", "tmpfs", 0, nullptr) != 0 or not fs::create_directories("/sys/class/drm")) { perror("no /sys of our own"); _exit(1); }
			run(n, work);
			fflush(stdout);
			umount("/sys");
			_exit(0);
		}
		int status = 0;
		waitpid(child, &status, 0);
		if (status != 0) { fprintf(stderr, "case %d ended with %x\n", n, status); return 1; }
	}
}
