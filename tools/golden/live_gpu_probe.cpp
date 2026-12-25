// Prints what btop v1.4.8's own Apple gpu collector sees on this Mac, in the format of the Rust test
// collect::apple_gpu::tests::live. live_gpu.sh builds and compares the two (rtop, Apache-2.0; original, not ported).
#include <chrono>
#include <cstdio>
#include <thread>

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
	int width = 100;
	extern vector<gpu_info> gpus;
	namespace AppleSilicon { extern vector<uint32_t> gpu_freqs; bool init(); }
}

static string join(const auto& values, size_t from = 0) {
	string out;
	for (size_t i = from; i < values.size(); i++) out += (i > from ? "," : "") + std::to_string(values[i]);
	return out;
}

int main() {
	if (not Gpu::AppleSilicon::init()) return 1;
	for (int i = 0; i < 5; i++) { std::this_thread::sleep_for(std::chrono::seconds(1)); Gpu::collect(false); }
	const auto& g = Gpu::gpus[0];
	const auto& p = g.gpu_percent;
	const auto& sup = g.supported_functions;
	const int rows = sup.gpu_utilization + sup.pwr_usage + (sup.encoder_utilization or sup.decoder_utilization)
		+ (sup.mem_total or sup.mem_used) * (1 + 2*(sup.mem_total and sup.mem_used) + 2*sup.mem_utilization);
	printf("LIVE name %s\n", Gpu::gpu_names[0].c_str());
	printf("LIVE freqs %s\n", join(Gpu::AppleSilicon::gpu_freqs).c_str());
	printf("LIVE supported %d\n", rows);
	printf("LIVE sizes %zu,%zu,%zu,%zu\n", p.at("gpu-totals").size(), p.at("gpu-vram-totals").size(), p.at("gpu-pwr-totals").size(), g.temp.size());
	printf("LIVE memory_total %lld\n", g.mem_total);
	printf("LIVE memory_used %lld\n", g.mem_used);
	printf("LIVE temp %lld\n", g.temp.back());
	printf("LIVE totals %s\n", join(p.at("gpu-totals"), 1).c_str());
	printf("LIVE milliwatts %lld\n", g.pwr_usage);
}
