//! Ported from libc++'s <regex> (LLVM, Apache-2.0 with LLVM exceptions): POSIX extended expressions on bytes, in the C
//! locale, as btop's process filter has them from `std::regex::extended`. It takes and refuses the same expressions,
//! and gives up on the ones that take too long after the same number of steps.
//!
//! btop on Linux takes and refuses other expressions. That grammar, everything under `Grammar::Linux`, was written for
//! rtop from the POSIX rules (IEEE Std 1003.1, Base Definitions, chapter 9) and the recorded answers of the compiled
//! btop (tests/golden/proc_linux.tsv), not from libstdc++'s source.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::RangeInclusive;

use crate::tools::to_bytes;

/// Whose btop to agree with on what a valid expression is: they are built with different C++ libraries
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grammar {
    Macos,
    /// C's `char` has a sign on Intel and none on ARM: that is the order of the bytes in a range such as [a-z]
    Linux {
        is_signed: bool,
    },
}

impl Default for Grammar {
    fn default() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Linux {
                is_signed: std::ffi::c_char::MIN != 0,
            }
        }
    }
}

impl Grammar {
    fn is_linux(self) -> bool {
        self != Self::Macos
    }
}

/// The match takes more steps than C++ allows: btop then shows no match
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TooComplex;

type Answer = Result<bool, TooComplex>;

/// A text, and whether all of it has to match
type Question = (bool, Vec<u8>);

/// `_LIBCPP_REGEX_COMPLEXITY_FACTOR`: how many steps for each byte of the text
const STEPS_PER_BYTE: usize = 4096;

/// Linux refuses an expression that needs more states than this, by its own way of counting: see `Parser::size`
const MAX_SIZE: usize = 100_000;

/// The states that a match on Linux remembers before it gives up, and the numbers in all of them: some 100 MB
const MAX_SEEN: usize = 1 << 20;
const MAX_NUMBERS: usize = 1 << 24;

/// How many matches may take all of that in one round, which is an update of the process list. The texts that are left
/// are too complex until the next one
const MOST_IN_A_ROUND: usize = 8;

/// The answers that are kept
const MAX_KNOWN: usize = 4096;

/// What a node of the state machine does; most then go on to `Node::first`
enum Step {
    End,
    Empty,
    /// Back to the loop that `first` is
    Repeat,
    /// `first` between min and max times, then `second`. The groups inside are forgotten on every turn
    Loop {
        id: usize,
        min: usize,
        max: usize,
        groups: std::ops::Range<usize>,
    },
    /// `first` or `second`
    Either,
    GroupStart(usize),
    GroupEnd(usize),
    /// The text of a group once more
    Again(usize),
    LineStart,
    LineEnd,
    Any,
    Byte(u8),
    /// Bit by bit, the bytes that match
    Set([u128; 2]),
}

struct Node {
    step: Step,
    first: usize,
    second: usize,
}

pub struct Regex {
    grammar: Grammar,
    nodes: Vec<Node>,
    loops: usize,
    groups: usize,
    memory: RefCell<Memory>,
    /// What takes long on Linux, with its answer, or None until its turn comes
    known: RefCell<HashMap<Question, Option<Answer>>>,
    /// The part of a round that is used up, in numbers of remembered states
    used: Cell<usize>,
}

/// The states of a match, kept for the next one
#[derive(Default)]
struct Memory {
    /// States of `Regex::stride` numbers each: node, place in the text, 1 when a loop's turn ends; then for each loop
    /// its turns and where the last one began, and for each group its start and end, or NONE
    states: Vec<usize>,
    free: Vec<usize>,
    /// The states to go on with, the last one first
    queue: VecDeque<usize>,
}

const NODE: usize = 0;
const AT: usize = 1;
const REPEATS: usize = 2;
const LOOPS: usize = 3;
const NONE: usize = usize::MAX;

impl Regex {
    /// None when <pattern> is not a valid expression
    pub fn new(pattern: &str, grammar: Grammar) -> Option<Self> {
        let pattern = to_bytes(pattern);
        let mut parser = Parser {
            grammar,
            rest: &pattern,
            nodes: Vec::new(),
            end: 0,
            open: 0,
            groups: 0,
            loops: 0,
            size: 3,
            dropped: 0,
        };
        // the end of the expression, and an empty start before it
        for step in [Step::Empty, Step::End] {
            parser.nodes.push(Node {
                step,
                first: 1,
                second: 0,
            });
        }
        parser.alternatives()?;
        let is_too_large = parser.is_linux() && parser.size + parser.dropped > MAX_SIZE;
        (parser.rest.is_empty() && !is_too_large).then(|| Self {
            grammar,
            nodes: parser.nodes,
            loops: parser.loops,
            groups: parser.groups,
            memory: RefCell::default(),
            known: RefCell::default(),
            used: Cell::default(),
        })
    }

    /// The next update of the list: texts that were left out get their turn
    pub fn next_round(&self) {
        self.used.set(0);
        let mut known = self.known.borrow_mut();
        if known.len() >= MAX_KNOWN {
            known.clear();
        }
    }

    /// C++'s `regex_search`: some part of <text> matches
    pub fn search(&self, text: &str) -> Answer {
        let text = to_bytes(text);
        self.matches_from(&text, 0..=text.len(), false)
    }

    /// C++'s `regex_match`: all of <text> matches
    pub fn matches(&self, text: &str) -> Answer {
        self.matches_from(&to_bytes(text), 0..=0, true)
    }

    /// Does a match start at one of <starts>. macOS gives up when that takes too long. Linux goes on, for minutes or
    /// until it crashes: rtop starts again there, and goes on from equal states only once. It keeps that answer
    fn matches_from(&self, text: &[u8], starts: RangeInclusive<usize>, is_full: bool) -> Answer {
        if !self.grammar.is_linux() {
            return self.matches_quickly(text, starts, is_full);
        }
        let mut known = self.known.borrow_mut();
        let key = || (is_full, text.to_vec());
        let is_known = if known.is_empty() {
            false
        } else {
            match known.get(&key()) {
                Some(Some(answer)) => return *answer,
                known => known.is_some(),
            }
        };
        if !is_known {
            let answer = self.matches_quickly(text, starts.clone(), is_full);
            if answer.is_ok() {
                return answer;
            }
        }
        if self.used.get() >= MOST_IN_A_ROUND * self.most_seen() {
            known.insert(key(), None);
            return Err(TooComplex);
        }
        let mut seen = HashSet::new();
        let mut answer = Ok(false);
        for start in starts {
            answer = self.matches_at(text, start, is_full, Some(&mut seen));
            if answer != Ok(false) {
                break;
            }
        }
        self.used.set(self.used.get() + seen.len());
        known.insert(key(), Some(answer));
        answer
    }

    fn matches_quickly(&self, text: &[u8], starts: RangeInclusive<usize>, is_full: bool) -> Answer {
        for start in starts {
            if self.matches_at(text, start, is_full, None)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// How many states a match remembers at most. Eight more for what a list and its place in the set take
    fn most_seen(&self) -> usize {
        MAX_SEEN.min(MAX_NUMBERS / (LOOPS + 2 * self.loops + 8))
    }

    /// `__match_at_start`: does a part of <text> from <start> on match, or all of it if it <is_full>. Without groups
    /// the states go through the text side by side, with groups each goes on to its end, as in C++. All of them are
    /// followed after a match too, unless it is the longest: that counts for the number of steps. On Linux each goes
    /// on to its end, and the first match will do. The states in <seen> led nowhere: without references to a group they
    /// never will
    fn matches_at(
        &self,
        text: &[u8],
        start: usize,
        is_full: bool,
        mut seen: Option<&mut HashSet<Vec<usize>>>,
    ) -> Answer {
        let is_linux = self.grammar.is_linux();
        let groups = LOOPS + 2 * self.loops;
        let stride = groups + 2 * self.groups;
        let most_seen = self.most_seen();
        let memory = &mut *self.memory.borrow_mut();
        let Memory {
            states,
            free,
            queue,
        } = memory;
        states.clear();
        states.resize(groups, 0);
        states.resize(stride, NONE);
        states[AT] = start;
        free.clear();
        queue.clear();
        queue.push_back(0);

        let (mut is_match, mut steps) = (false, 0);
        while let Some(&base) = queue.back() {
            steps += 1;
            let is_too_complex = match &seen {
                None => steps % STEPS_PER_BYTE == 0 && steps / STEPS_PER_BYTE >= text.len() - start,
                Some(seen) => seen.len() > most_seen,
            };
            if is_too_complex {
                return Err(TooComplex);
            }
            let state = &mut states[base..base + stride];
            let at = state[AT];
            let node = &self.nodes[state[NODE]];
            if let (Some(seen), Step::Loop { .. } | Step::Either) = (&mut seen, &node.step) {
                // of a turn's start only counts whether it was here
                let mut key = state[..groups].to_vec();
                for turn_at in key[LOOPS..].iter_mut().skip(1).step_by(2) {
                    *turn_at = usize::from(*turn_at == at);
                }
                if !seen.insert(key) {
                    queue.pop_back();
                    free.push(base);
                    continue;
                }
            }
            let mut consumed = 0;
            let is_next = match &node.step {
                Step::End => {
                    if !is_full || at == text.len() {
                        is_match = true;
                        if at == text.len() || is_linux {
                            break;
                        }
                    }
                    false
                }
                Step::Empty => true,
                Step::Repeat => {
                    state[REPEATS] = 1;
                    true
                }
                Step::Loop {
                    id,
                    min,
                    max,
                    groups: inside,
                } => {
                    let [turns, turn_at] = [LOOPS + 2 * id, LOOPS + 2 * id + 1];
                    let is_repeat = std::mem::take(&mut state[REPEATS]) == 1;
                    // without a largest number the turns after <min> are all the same
                    let most = if *max == usize::MAX { *min } else { *max };
                    let turn_number = if is_repeat { state[turns] + 1 } else { 0 };
                    state[turns] = turn_number.min(most);
                    let may_leave = state[turns] >= *min;
                    // a turn that took nothing is the last one
                    let may_turn =
                        state[turns] < *max && !(is_repeat && may_leave && state[turn_at] == at);
                    let mut turn = base;
                    if may_leave {
                        if may_turn {
                            turn = copy(states, free, base, stride);
                            queue.push_back(turn);
                        }
                        states[base + NODE] = node.second;
                        states[base + turns] = 0;
                        states[base + turn_at] = NONE;
                        if !may_turn {
                            continue;
                        }
                    }
                    let state = &mut states[turn..turn + stride];
                    state[NODE] = node.first;
                    state[turn_at] = at;
                    state[groups + 2 * inside.start..groups + 2 * inside.end].fill(NONE);
                    continue;
                }
                Step::Either => {
                    state[NODE] = node.second;
                    let other = copy(states, free, base, stride);
                    states[other + NODE] = node.first;
                    queue.push_back(other);
                    continue;
                }
                Step::GroupStart(group) => {
                    state[groups + 2 * group] = at;
                    true
                }
                Step::GroupEnd(group) => {
                    state[groups + 2 * group + 1] = at;
                    true
                }
                Step::Again(group) => {
                    let (from, to) = (state[groups + 2 * group], state[groups + 2 * group + 1]);
                    let is_again = to != NONE && text[at..].starts_with(&text[from..to]);
                    if is_again {
                        state[AT] += to - from;
                    }
                    is_again
                }
                Step::LineStart => at == 0,
                Step::LineEnd => at == text.len(),
                step => {
                    consumed = 1;
                    text.get(at).is_some_and(|&byte| match step {
                        Step::Byte(b) => *b == byte,
                        Step::Set(set) => set[usize::from(byte >> 7)] >> (byte & 127) & 1 == 1,
                        _ => byte != 0,
                    })
                }
            };
            if !is_next {
                queue.pop_back();
                free.push(base);
                continue;
            }
            state[NODE] = node.first;
            state[AT] += consumed;
            if consumed == 1 && self.groups == 0 && !is_linux {
                queue.pop_back();
                queue.push_front(base);
            }
        }
        Ok(is_match)
    }
}

/// A copy of the state at <base>, in the room of one that is done if there is one
fn copy(states: &mut Vec<usize>, free: &mut Vec<usize>, base: usize, stride: usize) -> usize {
    let from = base..base + stride;
    if let Some(to) = free.pop() {
        states.copy_within(from, to);
        return to;
    }
    states.extend_from_within(from);
    states.len() - stride
}

/// Reads an expression by the rules of `basic_regex::__parse_extended_reg_exp`
struct Parser<'a> {
    grammar: Grammar,
    rest: &'a [u8],
    nodes: Vec<Node>,
    /// The last node, whose `first` is the end of the expression
    end: usize,
    /// Groups that are open, all so far, and loops
    open: usize,
    groups: usize,
    loops: usize,
    /// The states that Linux counts so far, and those of parts whose copies took their place. The sums were found by
    /// asking for the largest n in `a{n}`, `(a|b){n}` and the like
    size: usize,
    dropped: usize,
}

impl Parser<'_> {
    fn is_linux(&self) -> bool {
        self.grammar.is_linux()
    }

    /// Take the next byte if it is <byte>
    fn take(&mut self, byte: u8) -> bool {
        let is_next = self.rest.first() == Some(&byte);
        if is_next {
            self.rest = &self.rest[1..];
        }
        is_next
    }

    fn add(&mut self, step: Step, first: usize, second: usize) -> usize {
        self.nodes.push(Node {
            step,
            first,
            second,
        });
        self.nodes.len() - 1
    }

    /// Put a node between the last one and the end
    fn push(&mut self, step: Step) {
        let node = self.add(step, self.nodes[self.end].first, 0);
        self.nodes[self.end].first = node;
        self.end = node;
        self.size += 1;
    }

    /// Make a loop of what follows <start>
    fn push_loop(&mut self, start: usize, groups: usize, min: usize, max: usize) {
        let after = self.add(Step::Empty, self.nodes[self.end].first, 0);
        let step = Step::Loop {
            id: self.loops,
            min,
            max,
            groups: groups..self.groups,
        };
        let turns = self.add(step, self.nodes[start].first, after);
        self.nodes[self.end].first = self.add(Step::Repeat, turns, 0);
        self.nodes[start].first = turns;
        self.end = after;
        self.loops += 1;
    }

    /// Make a choice between what follows <start> and what follows <other>
    fn push_either(&mut self, start: usize, other: usize) {
        let (first, second) = (self.nodes[start].first, self.nodes[other].first);
        self.nodes[start].first = self.add(Step::Either, first, second);
        let join = self.add(Step::Empty, self.nodes[self.end].first, 0);
        self.nodes[other].first = join;
        self.nodes[self.end].first = self.add(Step::Empty, join, 0);
        self.end = join;
        self.size += 2;
    }

    /// Parts with '|' between them. Only Linux takes an empty one
    fn alternatives(&mut self) -> Option<()> {
        let start = self.end;
        self.branch()?;
        while self.take(b'|') {
            let other = self.end;
            self.branch()?;
            self.push_either(start, other);
        }
        Some(())
    }

    fn branch(&mut self) -> Option<()> {
        if self.is_linux() {
            self.push(Step::Empty);
        }
        let mut parts = 0;
        while self.part()? {
            parts += 1;
        }
        (parts > 0 || self.is_linux()).then_some(())
    }

    /// One character, set, anchor or group and how often it repeats. False when there is none here.
    /// On Linux a ')' alone is not a character, an anchor does not repeat, and any other part may repeat several times
    fn part(&mut self) -> Option<bool> {
        let (start, groups, size) = (self.end, self.groups, self.size);
        let Some((&byte, after)) = self.rest.split_first() else {
            return Some(false);
        };
        match byte {
            b'*' | b'+' | b'?' | b'{' | b'|' => return Some(false),
            b')' if self.open > 0 || self.is_linux() => return Some(false),
            b'[' => {
                self.rest = after;
                let set = self.set()?;
                self.push(Step::Set(set));
            }
            b'(' => {
                self.rest = after;
                self.push(Step::GroupStart(groups));
                self.groups += 1;
                self.open += 1;
                self.alternatives()?;
                if !self.take(b')') {
                    return None;
                }
                self.open -= 1;
                self.push(Step::GroupEnd(groups));
            }
            b'\\' => {
                let (&escaped, after) = after.split_first()?;
                self.rest = after;
                match escaped {
                    b'1'..=b'9'
                        if !self.is_linux() && usize::from(escaped - b'0') <= self.groups =>
                    {
                        self.push(Step::Again(usize::from(escaped - b'1')));
                    }
                    b'}' if self.is_linux() => return None,
                    _ if b"^.*[$\\()|+?{}".contains(&escaped) => self.push(Step::Byte(escaped)),
                    _ => return None,
                }
            }
            _ => {
                self.rest = after;
                self.push(match byte {
                    b'^' => Step::LineStart,
                    b'$' => Step::LineEnd,
                    b'.' => Step::Any,
                    _ => Step::Byte(byte),
                });
            }
        }
        let is_anchor = matches!(byte, b'^' | b'$');
        if !(self.is_linux() && is_anchor) {
            while self.repeat(start, groups, size)? && self.is_linux() {}
        }
        Some(true)
    }

    /// '*', '+', '?' or numbers in braces for what follows <start>, where there were <groups> and the size was
    /// <before>. False when there is none here
    fn repeat(&mut self, start: usize, groups: usize, before: usize) -> Option<bool> {
        let (min, max) = if self.take(b'*') {
            self.size += 1;
            (0, usize::MAX)
        } else if self.take(b'+') {
            self.size += 1;
            (1, usize::MAX)
        } else if self.take(b'?') {
            self.size += 2;
            (0, 1)
        } else if self.take(b'{') {
            let min = self.number()?;
            let max = match self.take(b',') {
                false => min,
                true if self.rest.first() == Some(&b'}') => usize::MAX,
                true => self.number()?,
            };
            if !self.take(b'}') || max < min {
                return None;
            }
            // on Linux this many copies, and the part itself is dropped
            let part = self.size - before;
            let optional = match max {
                usize::MAX => part,
                _ => (max - min) * (part + 1),
            };
            self.dropped += part;
            self.size = before + MAX_SIZE.min(2 + min * part + optional);
            (min, max)
        } else {
            return Some(false);
        };
        self.push_loop(start, groups, min, max);
        Some(true)
    }

    /// `__parse_DUP_COUNT`, with the limits of an int: macOS stops short of the largest
    fn number(&mut self) -> Option<usize> {
        let digits = self.rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let (number, after) = self.rest.split_at(digits);
        self.rest = after;
        let (first, others) = number.split_first()?;
        others.iter().try_fold(usize::from(first - b'0'), |n, b| {
            let next = n * 10 + usize::from(b - b'0');
            let is_fit = match self.grammar {
                Grammar::Macos => n < i32::MAX as usize / 10,
                Grammar::Linux { .. } => next <= i32::MAX as usize,
            };
            is_fit.then_some(next)
        })
    }

    /// A set after its '['. On Linux a '-' with something after it always makes a range, whose start is a character or
    /// its name and whose end is a character; macOS takes one that cannot do that for itself
    fn set(&mut self) -> Option<[u128; 2]> {
        let mut set = [0u128; 2];
        let mut add = |byte: u8| set[usize::from(byte >> 7)] |= 1 << (byte & 127);
        let sign = match self.grammar {
            Grammar::Linux { is_signed: true } => 128,
            _ => 0,
        };
        let is_negated = self.take(b'^');
        // a first ']' is itself: on Linux one like any other, which may start a range
        let mut is_first = self.is_linux();
        if !is_first && self.take(b']') {
            add(b']');
        }
        while std::mem::take(&mut is_first) || !self.take(b']') {
            match self.rest {
                [b'[', b':', ..] => {
                    let name = self.name()?.to_ascii_lowercase();
                    let is_in = CLASSES
                        .iter()
                        .find(|(class, _)| class.as_bytes() == name)?
                        .1;
                    (0..128).filter(is_in).for_each(&mut add);
                }
                [b'[', b'=', ..] => {
                    let byte = self.character()?;
                    add(byte);
                    if self.is_linux() {
                        add(byte.to_ascii_lowercase());
                        add(byte.to_ascii_uppercase());
                    }
                }
                _ => {
                    let from = self.member()?;
                    match self.rest {
                        [b'-', end, ..] if *end != b']' => {
                            self.rest = &self.rest[1..];
                            if self.is_linux()
                                && matches!(self.rest, [b'[', b'.' | b':' | b'=', ..])
                            {
                                return None;
                            }
                            let (from, to) = (from ^ sign, self.member()? ^ sign);
                            if to < from {
                                return None;
                            }
                            (from..=to).map(|byte| byte ^ sign).for_each(&mut add);
                        }
                        _ => {
                            add(from);
                            continue;
                        }
                    }
                }
            }
            // after a class or a range
            if self.is_linux() && matches!(self.rest, [b'-', next, ..] if *next != b']') {
                return None;
            }
        }
        Some(if is_negated {
            set.map(|half| !half)
        } else {
            set
        })
    }

    /// One byte, or a character by its name as in [.hyphen.]
    fn member(&mut self) -> Option<u8> {
        if self.rest.starts_with(b"[.") {
            return self.character();
        }
        let (&byte, after) = self.rest.split_first()?;
        self.rest = after;
        Some(byte)
    }

    /// What stands between "[." and ".]", or with ':' or '=' for the '.'
    fn name(&mut self) -> Option<&[u8]> {
        let (kind, name) = (self.rest[1], &self.rest[2..]);
        let length = name.windows(2).position(|end| end == [kind, b']'])?;
        self.rest = &name[length + 2..];
        Some(&name[..length])
    }

    fn character(&mut self) -> Option<u8> {
        let (is_linux, others) = match self.grammar {
            Grammar::Macos => (false, MACOS_NAMES),
            Grammar::Linux { .. } => (true, LINUX_NAMES),
        };
        match self.name()? {
            [byte] if !is_linux || byte.is_ascii_alphabetic() => Some(*byte),
            name => {
                let mut names = NAMES.iter().chain(others);
                Some(names.find(|(long, _)| long.as_bytes() == name)?.1)
            }
        }
    }
}

type IsIn = fn(&u8) -> bool;

/// The classes of characters, as in [:digit:]. The one-letter ones are C++'s own
#[rustfmt::skip]
const CLASSES: &[(&str, IsIn)] = &[
    ("alnum", u8::is_ascii_alphanumeric), ("alpha", u8::is_ascii_alphabetic), ("blank", |b| matches!(b, b' ' | b'\t')),
    ("cntrl", u8::is_ascii_control), ("d", u8::is_ascii_digit), ("digit", u8::is_ascii_digit),
    ("graph", u8::is_ascii_graphic), ("lower", u8::is_ascii_lowercase), ("print", |b| matches!(b, b' '..=b'~')),
    ("punct", u8::is_ascii_punctuation), ("s", |b| matches!(b, b' ' | 9..=13)), ("space", |b| matches!(b, b' ' | 9..=13)),
    ("upper", u8::is_ascii_uppercase), ("w", |b| b.is_ascii_alphanumeric() || *b == b'_'), ("xdigit", u8::is_ascii_hexdigit),
];

/// The characters that have a name in both C++ libraries, and those that have it in one
#[rustfmt::skip]
const NAMES: &[(&str, u8)] = &[
    ("alert", 7), ("backspace", 8), ("tab", 9),
    ("newline", 10), ("vertical-tab", 11), ("form-feed", 12), ("carriage-return", 13),
    ("space", b' '), ("exclamation-mark", b'!'), ("quotation-mark", b'"'), ("number-sign", b'#'),
    ("dollar-sign", b'$'), ("percent-sign", b'%'), ("ampersand", b'&'), ("apostrophe", b'\''),
    ("left-parenthesis", b'('), ("right-parenthesis", b')'), ("asterisk", b'*'), ("plus-sign", b'+'),
    ("comma", b','), ("hyphen", b'-'), ("period", b'.'),
    ("slash", b'/'), ("zero", b'0'), ("one", b'1'), ("two", b'2'), ("three", b'3'),
    ("four", b'4'), ("five", b'5'), ("six", b'6'), ("seven", b'7'), ("eight", b'8'), ("nine", b'9'),
    ("colon", b':'), ("semicolon", b';'), ("less-than-sign", b'<'), ("equals-sign", b'='),
    ("greater-than-sign", b'>'), ("question-mark", b'?'), ("commercial-at", b'@'), ("left-square-bracket", b'['),
    ("backslash", b'\\'), ("right-square-bracket", b']'), ("circumflex", b'^'),
    ("underscore", b'_'), ("grave-accent", b'`'),
    ("left-curly-bracket", b'{'), ("vertical-line", b'|'),
    ("right-curly-bracket", b'}'), ("tilde", b'~'),
];
#[rustfmt::skip]
const MACOS_NAMES: &[(&str, u8)] = &[
    ("hyphen-minus", b'-'), ("full-stop", b'.'), ("solidus", b'/'), ("reverse-solidus", b'\\'),
    ("circumflex-accent", b'^'), ("low-line", b'_'), ("left-brace", b'{'), ("right-brace", b'}'),
];
#[rustfmt::skip]
const LINUX_NAMES: &[(&str, u8)] = &[
    ("NUL", 0), ("SOH", 1), ("STX", 2), ("ETX", 3), ("EOT", 4), ("ENQ", 5), ("ACK", 6), ("SO", 14), ("SI", 15),
    ("DLE", 16), ("DC1", 17), ("DC2", 18), ("DC3", 19), ("DC4", 20), ("NAK", 21), ("SYN", 22), ("ETB", 23),
    ("CAN", 24), ("EM", 25), ("SUB", 26), ("ESC", 27), ("IS4", 28), ("IS3", 29), ("IS2", 30), ("IS1", 31), ("DEL", 127),
];

#[cfg(test)]
mod tests {
    use super::*;

    const ARM: Grammar = Grammar::Linux { is_signed: false };
    const INTEL: Grammar = Grammar::Linux { is_signed: true };

    /// `std::regex`'s answers on Linux, with g++'s -fsigned-char for Intel's
    #[test]
    fn a_range_follows_the_sign_of_char() {
        let matching = |pattern: &[u8], grammar| {
            let regex = Regex::new(&crate::tools::from_bytes(pattern), grammar)?;
            let is_match = |byte: &u8| regex.matches(&crate::tools::from_bytes(&[*byte])).unwrap();
            Some((1..=255).filter(is_match).collect::<Vec<u8>>())
        };
        let up_to_a: Vec<u8> = (1..=b'a').chain([255]).collect();
        assert_eq!(matching(b"[a-\xff]", ARM), Some((b'a'..=255).collect()));
        assert_eq!(matching(b"[a-\xff]", INTEL), None);
        assert_eq!(matching(b"[\xff-a]", ARM), None);
        assert_eq!(matching(b"[\xff-a]", INTEL), Some(up_to_a));
    }

    /// The largest numbers that `std::regex` takes on Linux (g++ 14.2), found by asking it
    #[test]
    fn linux_refuses_what_needs_too_many_states() {
        for (pattern, largest) in [
            ("a{#}", 99_993),
            ("a{#}b{1000}", 98_990),
            ("a{0,#}", 49_996),
            ("a{1,#}", 49_997),
            ("a{#,}", 99_992),
            ("a{#}{0}", 99_991),
            ("a|b{#}", 99_989),
            ("(){#}", 33_330),
            ("(a){#}", 24_997),
            ("(a|b|c){#}", 8_331),
            ("(a?){#}", 16_664),
            ("a{0,100}{#}", 494),
            ("(a{2,}){#}", 12_498),
            ("(a{#}){3}", 24_993),
        ] {
            let is_valid = |n: usize| {
                let pattern = pattern.replace('#', &n.to_string());
                Regex::new(&pattern, ARM).is_some()
            };
            assert!(is_valid(largest), "{pattern} with {largest}");
            assert!(!is_valid(largest + 1), "{pattern} after {largest}");
        }
    }

    /// What people type stays far below the limits, also on the longest command line that is kept and without a match
    #[test]
    fn everyday_filters_are_never_given_up() {
        let text = "/usr/lib/a-b/firefox --type=renderer aaaa ".repeat(24);
        for pattern in [
            ".*.*.*!",
            "(.*)(.*)(.*)!",
            "^(/[a-z-]+)+!",
            "([a-z]+[ /-]*)+!",
            "(a|b|-)+!",
            "(a*)*!",
            "(a+)+!",
            "([^ ]+ +)+!",
            "(fire|chrom).*(type|url)=(gpu|util)",
            "[0-9]{1,3}([.][0-9]{1,3}){3}",
        ] {
            let regex = Regex::new(pattern, ARM).unwrap();
            assert_eq!(regex.search(&text), Ok(false), "{pattern}");
            let known = regex.known.borrow();
            assert!(known.values().all(|a| a.is_some()), "{pattern}");
        }
    }

    /// Each loop makes the states larger, and there are as many texts as processes: neither may take all memory, nor
    /// minutes. A text that takes too long takes nothing from the others, however often it is asked
    #[test]
    fn linux_gives_up_on_loops_in_loops() {
        let regex = Regex::new(&format!("a{}b", "+".repeat(24)), ARM).unwrap();
        let slow = |i: usize| "a".repeat(40 + i);
        for _ in 0..3 * MOST_IN_A_ROUND {
            regex.next_round();
            assert_eq!(regex.search(&slow(0)), Err(TooComplex));
            assert_eq!(regex.search("ab"), Ok(true));
        }
        assert_eq!(regex.used.get(), 0, "the answer is known");

        // more slow ones than a round takes: the last ones get their turn in the next, and the quick one is always right
        let states = regex.most_seen() + 1;
        for (used, waiting) in [(MOST_IN_A_ROUND * states, 2), (2 * states, 0), (0, 0)] {
            regex.next_round();
            for i in 1..=MOST_IN_A_ROUND + 2 {
                assert_eq!(regex.search(&slow(i)), Err(TooComplex));
            }
            assert_eq!(regex.search("ab"), Ok(true));
            assert_eq!(regex.used.get(), used);
            let known = regex.known.borrow();
            assert_eq!(known.values().filter(|a| a.is_none()).count(), waiting);
        }
    }
}
