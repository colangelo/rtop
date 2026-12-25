// The random numbers, texts and rows that proc_probe.cpp (macOS) and proc_linux_probe.cpp share: what btop's own
// Proc::matches_filter and the system's std::regex answer. The two systems' libraries differ, so each has its own rows
// (rtop, Apache-2.0; original, not ported).
#pragma once
#ifdef __linux__
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>
#endif

#include <bit>
#include <cstdio>
#include <regex>
#include <string>
#include <tuple>
#include <vector>

#include "btop_shared.hpp"

static uint32_t state = 20261225;
static int rnd(int below) { state = state * 1664525u + 1013904223u; return (state >> 8) % below; }
static bool one_in(int n) { return rnd(n) == 0; }
template <typename T> static const T& pick(const vector<T>& from) { return from[rnd(from.size())]; }

static string join(const auto& values, const char* by) { string out; bool first = true; for (const auto& v : values) { if (not first) out += by; out += v; first = false; } return out; }
static string hex(std::string_view bytes) { string out; char b[3]; for (unsigned char c : bytes) { snprintf(b, sizeof b, "%02x", c); out += b; } return out; }
static string bits(double v) { return fmt::format("{:x}", std::bit_cast<uint64_t>(v)); }

//* The answers of <ask>. Linux's library recurses: some expressions take minutes, or all of the stack and the program
//* with it. There every answer comes from a child process, "?" when it gave none within a second of cpu time
static string guarded(const auto& ask) {
#ifdef __linux__
	int ends[2];
	if (pipe(ends) != 0) abort();
	fflush(stdout);
	const pid_t child = fork();
	if (child == 0) {
		const rlimit second {1, 1}, gigabyte {1 << 30, 1 << 30}, none {0, 0};
		setrlimit(RLIMIT_CPU, &second); setrlimit(RLIMIT_AS, &gigabyte); setrlimit(RLIMIT_CORE, &none);
		close(2);
		const string answers = ask();
		_exit(write(ends[1], answers.data(), answers.size()) == static_cast<ssize_t>(answers.size()) ? 0 : 1);
	}
	close(ends[1]);
	string answers(4096, '\0');
	answers.resize(std::max<ssize_t>(0, read(ends[0], answers.data(), answers.size())));
	close(ends[0]);
	int status = 0;
	if (child < 0 or waitpid(child, &status, 0) != child) abort();
	return status == 0 ? answers : "?";
#else
	return ask();
#endif
}

// ---- the filter alone: every answer for a few processes
static void filters() {
	const vector<std::tuple<size_t, string, string, string>> some {{1, "launchd", "/sbin/launchd", "root"}, {123, "zsh", "-zsh", "anna"}, {90210, "A B", "/Applications/A B.app/Contents/MacOS/A B --type=x", "anna"},
		{45, "node", "node a.js {1,2} [x] (y) a+b c|d $HOME ^top a\\b", "_www"}, {7, "", "", ""}, {77, "aab", "ab", "b"}, {5, "日本", "日本 é", "josé"}, {6, "bad\xff", "a\xff" "b", "x"}, {8, "a-b_c.d", "a\tb", "A"}};
	vector<Proc::proc_info> list;
	vector<string> shown;
	for (const auto& [pid, name, cmd, user] : some) {
		Proc::proc_info p; p.pid = pid; p.name = name; p.cmd = cmd; p.user = user;
		list.push_back(p); shown.push_back(fmt::format("{}:{}:{}:{}", pid, hex(name), hex(cmd), hex(user)));
	}
	const auto put = [&](const string& filter) {
		const string answers = guarded([&] {
			string answers;
			for (const auto& p : list) answers += Proc::matches_filter(p, filter) ? '1' : '0';
			return answers;
		});
		printf("filter\t%s\t%s\t%s\n", hex(filter).c_str(), join(shown, ";").c_str(), answers.c_str());
	};
	for (const char* f : {"", " ", "a", "A", "ZSH", "launchd", "/sbin", "root", "ROOT", "1", "12", "123", "1234", "a b", "é", "É", "日", "日本", "\t", ".", "*", "[", "-", "x!", "a!",
			"!", "!!", "! ", "!a", "!A", "!^a", "!b$", "!^$", "!.", "!.*", "!.+", "!^zsh$", "!-zsh", "!^-", "!zsh|node", "!^(zsh|node)$", "!(zsh", "!zsh)", "!()", "!(|a)", "!(a|)", "!a|", "!|a", "!a||b",
			"!*", "!*a", "!+a", "!?a", "!a**", "!a*+", "!a+?", "!a{2}", "!a{2,}", "!a{1,2}b", "!a{,2}", "!a{", "!a{1", "!a{1,", "!a{2,1}", "!{", "!{1}", "!}", "!a}", "!a{x}", "![", "![a", "![a]", "![^a]", "![]", "![]a]", "![^]a]",
			"![a-c]", "![c-a]", "![a-]", "![-a]", "![a-c-e]", "![[:digit:]]", "![[:alpha:]]+", "![[:foo:]]", "![[:digit:]", "![:digit:]", "![[.a.]]", "![[.hyphen.]]", "![[=a=]]", "![0-9]{3}", "![[:space:]]", "![[:upper:]]", "![\\]", "![\\.]",
			"!\\", "!\\.", "!\\\\", "!\\[", "!\\(", "!\\)", "!\\{", "!\\}", "!\\]", "!\\|", "!\\*", "!\\+", "!\\?", "!\\^", "!\\$", "!\\/", "!\\d", "!\\w", "!\\s", "!\\b", "!\\n", "!\\t", "!\\1", "!(a)\\1", "!(a)(b)\\2", "!(a)\\2", "!\\-",
			"!a^", "!$a", "!a$b", "!^^a", "!a$$", "!(^a)", "!(a$)", "!^*", "!(*a)", "!(+a)", "!|", "!(", "!)", "!((a)", "!(a))", "!((a)b)", "!((a|b)c)*", "!(a*)*", "!(a|ab)(c|bcd)", "!é", "!日.", "!^.{6}$", "!^.{2}$", "!josé", "![é]", "![日本]", "!\xff", "![\xff]", "!a.b", "!.*app.*", "!/", "!//",
			"!(?:a)", "!(?=a)", "!a??", "!a{0}", "!a{0,0}b", "!a{256}", "!a{99999}", "!#", "! a", "!a b", "!A B", "!^A", "!\t"})
		put(f);
	// the characters that have a name, and a few that have not: which bytes match
	for (const string name : {"alnum", "alpha", "blank", "cntrl", "digit", "graph", "lower", "print", "punct", "space", "upper", "xdigit", "d", "s", "w", "Print", "word", "SOH", "STX", "ETX", "EOT", "ENQ", "ACK", "alert", "backspace", "tab", "newline", "vertical-tab", "form-feed", "carriage-return", "SO", "SI", "DLE", "DC1", "DC2", "DC3", "DC4", "NAK", "SYN", "ETB", "CAN", "EM", "SUB", "ESC", "IS4", "IS3", "IS2", "IS1", "space", "exclamation-mark", "quotation-mark", "number-sign", "dollar-sign", "percent-sign", "ampersand", "apostrophe", "left-parenthesis", "right-parenthesis", "asterisk", "plus-sign", "comma", "hyphen", "hyphen-minus", "period", "full-stop", "slash", "solidus", "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "colon", "semicolon", "less-than-sign", "equals-sign", "greater-than-sign", "question-mark", "commercial-at", "left-square-bracket", "backslash", "reverse-solidus", "right-square-bracket", "circumflex", "circumflex-accent", "underscore", "low-line", "grave-accent", "left-brace", "left-curly-bracket", "vertical-line", "right-brace", "right-curly-bracket", "tilde", "DEL", "BEL", "BS", "LF", "dash", "Hyphen", "hyphe", "ab", "a", "Z", "5", "-", "é"})
		for (const string kind : {".", "=", ":"}) {
			string bytes;
			for (int byte = 1; byte < 256; byte++) {
				Proc::proc_info p; p.pid = 10; p.cmd = string(1, static_cast<char>(byte));
				if (Proc::matches_filter(p, "!^[[" + kind + name + kind + "]]$")) bytes += p.cmd;
			}
			printf("named\t%s\t%s\n", hex(kind + name + kind).c_str(), hex(bytes).c_str());
		}
	const string letters = "aab1.*+?|()[]{}^$\\-,";
	for (int n = 0; n < 700; n++) {
		string f = "!";
		for (int i = 0, size = 1 + rnd(7); i < size; i++) f += letters[rnd(letters.size())];
		put(f);
	}
}

// ---- the expressions alone, on short and on long texts: for each text a digit for search and one for match, 0 no, 1 yes,
// 2 too complex; nothing for an expression that is not valid
static void regexes() {
	vector<string> texts {"", "a", "b", "aab", "abcabc", "a-b_c.d [x] 42", "\xff" "a\xc3\xa9", "a\nb", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", ""};
	for (int i = 0; i < 100; i++) texts.back() += "ab"[i % 7 == 3];
	string row = "texts\t";
	for (size_t i = 0; i < texts.size(); i++) row += (i ? "," : "") + hex(texts[i]);
	printf("%s\t\n", row.c_str());
	const auto put = [&](const string& pattern) {
		const string answers = guarded([&] {
			string answers;
			try {
				const std::regex regex {pattern, std::regex::extended};
				for (const auto& text : texts) {
					try { answers += std::regex_search(text, regex) ? '1' : '0'; } catch (const std::regex_error&) { answers += '2'; }
					try { answers += std::regex_match(text, regex) ? '1' : '0'; } catch (const std::regex_error&) { answers += '2'; }
				}
			} catch (const std::regex_error&) { answers.clear(); }
			return answers;
		});
		printf("regex\t%s\t%s\n", hex(pattern).c_str(), answers.c_str());
	};
	for (const char* p : {"(a*)(a*)(a*)(a*)\\4\\3\\2\\1b", "(a{1,255}){1,255}b", "(a*)*b", "(a*)*", "(a|a)*b", "(a+)+b", "(a|aa)+$", "a{256}", "a{0}", "(a{0,3}b?){2,5}$", "(.*)(.*)(.*)(.*)(.*)x",
			"(.*)\\1", "((a)|b)*\\2", "((a)|b)*c\\2", "(a*)(b*)\\1\\2$", "(^|a)b", "(a|b$)*", "^*a", "$*a", "$+", "(^a|b)*$", "a{214748363}", "a{214748364}", "a{2147483639}", "a{2147483640}", "a{0,2147483639}", "(a{0}){3}b", "((a?)*)*b", "((a?){3}){3}b",
			"[)-[:alpha:]]", "[a-[.c.]]", "[[.a.]-c]", "[[=a=]-c]", "[[:alpha:]-z]", "[a-c-e]", "[]-a]", "[^]-a]", "[--a]", "[a--]", "[-", "[[.", "[[.a", "[[.a.", "[[.a.]", "[[:]]", "[[::]]", "[[..]]", "[[==]]", "[[:DIGIT:]]", "[[:Alpha:]]", "[[:w:]]+", "[[:s:]]", "[[:d:]]", "[[:W:]]",
			"[\\]]", "[\\-a]", "[[]", "[[a]", "[]", "[^]", "[^", "[a-", "[a-\xff]", "[\xc3-\xff]", "[[.\xff.]]", "[[=\xff=]]", "[^\xff]", "\xff", "[^a]", "[^[:alpha:]]", "\\1", "(a\\1)", "(\\1)", "(a)|\\1", "(a)\\1*", "\\0", "\\", "()", "(a", "a)", ")", "}", "{", "a{,2}", "a{1", "a{1,", "a{1,x}", "a{x}"})
		put(p);
	const vector<string> parts {"a", "a", "a", "b", "b", "c", "-", "_", ".", ".", "[", "]", "[^", "(", "(", ")", ")", "|", "*", "*", "+", "?", "{", "}", "{2}", "{1,3}", "{0,}", "{0,1}", "{0}", ",", "1", "2", "^", "$", "\\", "\\1", "\\2", "\\.", "\xff", "\xc3", " ",
		"[ab]", "[^b]", "[a-c]", "[[:alpha:]]", "[:alpha:]", "[:digit:]", "[.a.]", "[.hyphen.]", "[=b=]", "[=", ".]", ":]", "(a|b)", "(a*)", "(b?)", "(ab|a)", "(.*)"};
	for (int n = 0; n < 6000; n++) {
		string pattern;
		for (int i = 0, size = 1 + rnd(n % 2 ? 6 : 14); i < size; i++) pattern += parts[rnd(parts.size())];
		put(pattern);
	}
}
