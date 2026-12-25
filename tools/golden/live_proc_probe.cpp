// Prints what btop v1.4.8's own Proc::collect sees on this Mac, in the format of the Rust test
// collect::macos_proc::tests::live. live_proc.sh builds and compares the two (rtop, Apache-2.0; original, not ported).
#include <chrono>
#include <cstdio>
#include <cstdlib>
#include <thread>
#include <unistd.h>
#include <mach/mach_time.h>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"proc_reversed", false}, {"proc_per_core", false}, {"proc_tree", false},
		{"show_detailed", false}, {"pause_proc_list", false}, {"keep_dead_proc_usage", false}, {"proc_info_smaps", false}};
	std::unordered_map<std::string_view, int> ints {{"detailed_pid", 0}, {"proc_selected", 0}, {"proc_start", 0}};
	std::unordered_map<std::string_view, string> strings {{"proc_sorting", "cpu lazy"}, {"proc_filter", ""}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Shared { extern long clkTck, arg_max; extern double machTck; }
namespace Cpu { int width; }
namespace Proc { int width, selected_pid, select_max; bool redraw; }

static string hex(const string& text) {
	string out;
	char two[3];
	for (unsigned char c : text) { snprintf(two, sizeof two, "%02x", c); out += two; }
	return out;
}

int main() {
	// the part of Shared::init that Proc::collect uses
	Shared::coreCount = sysconf(_SC_NPROCESSORS_ONLN);
	mach_timebase_info_data_t convf;
	mach_timebase_info(&convf);
	Shared::machTck = convf.numer / convf.denom;
	Shared::clkTck = sysconf(_SC_CLK_TCK);
	Shared::arg_max = sysconf(_SC_ARG_MAX);

	using namespace std::chrono;
	const auto now = [] { return (long long)duration_cast<microseconds>(system_clock::now().time_since_epoch()).count(); };
	const long start = atol(getenv("LIVE_START"));
	printf("LIVE self %d\n", getpid());
	for (int n = 0; n < 6; n++) {
		std::this_thread::sleep_until(system_clock::time_point(seconds(start + n)));
		const auto begin = now();
		const auto& procs = Proc::collect(false);
		printf("LIVE at %d %lld %lld\n", n, begin, now());
		for (const auto& p : procs)
			printf("LIVE proc %d %zu %llu %llu %lld %d %zu %llu %.3f %.6f u%s n%s c%s\n", n, p.pid, p.cpu_s, p.ppid, p.p_nice, p.state,
				p.threads, p.mem, p.cpu_p, p.cpu_c, hex(p.user).c_str(), hex(p.name).c_str(), hex(p.cmd).c_str());
	}
}
