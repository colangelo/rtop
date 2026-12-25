// Records what btop v1.4.8's own Draw::Graph and Draw::Meter return, as tests/golden/graph.tsv.
// Linked by build.sh against btop's unmodified btop_draw.cpp and btop_tools.cpp; -dead_strip leaves only the code
// used here, so the five globals below are all it needs (rtop, Apache-2.0; original, not ported).
#include <cstdio>
#include <deque>

#include "btop_config.hpp"
#include "btop_draw.hpp"
#include "btop_theme.hpp"

namespace Config {
	std::unordered_map<std::string_view, bool> bools;
	std::unordered_map<std::string_view, string> strings;
}
namespace Theme {
	std::unordered_map<string, string> colors {{"meter_bg", "\x1b[48;5;9m"}};
	std::unordered_map<string, array<string, 101>> gradients;
}
namespace Fx { string reset = "\x1b[0m"; }

static string esc(const string& s) {
	string out;
	for (char c : s) if (c == '\x1b') out += "\\e"; else out += c;
	return out;
}

static uint32_t state = 20261224;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }

int main() {
	for (int i = 0; i <= 100; i++) Theme::gradients["cpu"][i] = "\x1b[38;5;" + std::to_string(i) + "m";

	for (int width : {-1, 0, 1, 2, 3, 7, 10, 33, 100, 120}) for (bool invert : {false, true}) {
		Draw::Meter meter(width, "cpu", invert);
		for (int value : {-5, 0, 1, 14, 15, 33, 50, 51, 99, 100, 140})
			printf("meter\t%d\t%d\t%d\t%s\n", width, invert, value, esc(meter(value)).c_str());
	}

	const char* symbols[] = {"default", "braille", "block", "tty"};
	for (int n = 0; n < 1200; n++) {
		// graph_symbol and tty_mode in the config, then the box's own symbol
		const string cfg = symbols[1 + rnd(3)], symbol = symbols[rnd(4)];
		const bool tty = rnd(8) == 0, invert = rnd(2), no_zero = rnd(2);
		const int width = 1 + rnd(9), height = rnd(3) == 0 ? 1 : 1 + rnd(5);
		const string gradient = rnd(4) == 0 ? "" : "cpu";
		Config::bools["tty_mode"] = tty; Config::strings["graph_symbol"] = cfg;
		// scale: percentages, temperatures (offset -23), the vram offset (4), an offset alone, bytes per second
		const long long scales[5][3] = {{0, 0, 101}, {100, -23, 110}, {100, 4, 101}, {0, 5, 101}, {10 << 20, 0, 12 << 20}};
		const auto& [max_value, offset, top] = scales[rnd(5)];
		auto value = [&]() -> long long { switch (rnd(6)) { case 0: return 0; case 1: return top - 1; case 2: return rnd(4); default: return rnd(top); } };
		std::deque<long long> data(rnd(6) == 0 ? 0 : rnd(width * 3 + 2));
		string csv;
		for (auto& v : data) { v = value(); csv += std::to_string(v) + ","; }
		Draw::Graph graph(width, height, gradient, data, symbol, invert, no_zero, max_value, offset);
		string outs = esc(graph()), pushed;
		for (int step = 0; step < 3; step++) {
			data.push_back(value());
			pushed += std::to_string(data.back()) + ",";
			if (static_cast<int>(data.size()) > width * 2) data.pop_front();
			outs += "|" + esc(graph(data));
		}
		printf("graph\t%s\t%d\t%s\t%d\t%d\t%s\t%d\t%d\t%lld\t%lld\t%s\t%s\t%s\n", cfg.c_str(), tty, symbol.c_str(), width, height,
			gradient.c_str(), invert, no_zero, max_value, offset, csv.c_str(), pushed.c_str(), outs.c_str());
	}
}
