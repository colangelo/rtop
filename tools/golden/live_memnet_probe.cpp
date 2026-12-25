// Prints what btop v1.4.8's own mem and net collectors read on this Mac, in the format of the `live` tests in
// src/collect/mem.rs and net.rs. Built and run by live_memnet.sh (rtop, Apache-2.0; original, not ported).
#include <chrono>
#include <cstdio>
#include <thread>
#include <unistd.h>
#include <sys/sysctl.h>

#include "btop_config.hpp"
#include "btop_log.hpp"
#include "btop_shared.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools {{"show_swap", true}, {"show_disks", true}, {"swap_disk", true}, {"net_auto", true}, {"net_sync", true}};
	std::unordered_map<std::string_view, string> strings {{"disks_filter", ""}, {"net_iface", ""}};
}
namespace Logger::detail { bool is_enabled(Level) { return false; } void log_write(Level, std::string_view) {} }
namespace Runner { atomic<bool> stopping; }
namespace Cpu { int width = 100; }
namespace Shared { extern uint64_t totalMem; extern long pageSize; }
namespace Mem { int width = 100; bool redraw; extern int disk_ios; extern double old_uptime; }
namespace Net { int width = 100; bool redraw; extern uint64_t timestamp; }

int main(int argc, char** argv) {
	const int seconds = argc > 1 ? atoi(argv[1]) : 2;
	// the mem part of Shared::init, in its order
	Shared::pageSize = sysconf(_SC_PAGE_SIZE);
	int64_t memsize = 0;
	size_t size = sizeof(memsize);
	sysctlbyname("hw.memsize", &memsize, &size, nullptr, 0);
	Shared::totalMem = memsize;
	Mem::old_uptime = Tools::system_uptime();
	Mem::collect();
	Net::collect();
	std::this_thread::sleep_for(std::chrono::seconds(seconds));
	auto& mem = Mem::collect();
	auto& net = Net::collect();

	printf("LIVE total_mem %llu\n", (unsigned long long)Shared::totalMem);
	printf("LIVE used %llu\n", (unsigned long long)mem.stats.at("used"));
	printf("LIVE swap %s %llu\n", Mem::has_swap ? "true" : "false", (unsigned long long)mem.stats.at("swap_total"));
	string order;
	for (const auto& name : mem.disks_order) order += name + "=" + mem.disks.at(name).name + ";";
	printf("LIVE disks_order %s\n", order.c_str());
	printf("LIVE disks %zu\n", mem.disks.size());
	string used;
	for (const auto& name : mem.disks_order) used += std::to_string(mem.disks.at(name).used) + " ";
	printf("LIVE disk_used %s\n", used.c_str());
	printf("LIVE disk_ios %d\n", Mem::disk_ios);
	printf("LIVE iface %s\n", Net::selected_iface.c_str());
	printf("LIVE ip [%s] [%s] %s\n", net.ipv4.c_str(), net.ipv6.c_str(), net.connected ? "connected" : "down");
	printf("LIVE totals %llu %llu\n", (unsigned long long)net.stat.at("download").total, (unsigned long long)net.stat.at("upload").total);
	printf("LIVE speeds %llu %llu %d\n", (unsigned long long)net.stat.at("download").speed, (unsigned long long)net.stat.at("upload").speed, seconds);
}
