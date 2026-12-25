//! Ported from libc++'s <regex> (LLVM, Apache-2.0 with LLVM exceptions): POSIX extended expressions on bytes, in the C
//! locale, as btop's process filter has them from `std::regex::extended`. It takes and refuses the same expressions,
//! and gives up on the ones that take too long after the same number of steps.

use std::cell::RefCell;
use std::collections::VecDeque;

use crate::tools::to_bytes;

/// The match takes more steps than C++ allows: btop then shows no match
#[derive(Debug, PartialEq)]
pub struct TooComplex;

/// `_LIBCPP_REGEX_COMPLEXITY_FACTOR`: how many steps for each byte of the text
const STEPS_PER_BYTE: usize = 4096;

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
    nodes: Vec<Node>,
    loops: usize,
    groups: usize,
    memory: RefCell<Memory>,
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
    pub fn new(pattern: &str) -> Option<Self> {
        let pattern = to_bytes(pattern);
        let mut parser = Parser {
            rest: &pattern,
            nodes: Vec::new(),
            end: 0,
            open: 0,
            groups: 0,
            loops: 0,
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
        parser.rest.is_empty().then(|| Self {
            nodes: parser.nodes,
            loops: parser.loops,
            groups: parser.groups,
            memory: RefCell::default(),
        })
    }

    /// C++'s `regex_search`: some part of <text> matches
    pub fn search(&self, text: &str) -> Result<bool, TooComplex> {
        let text = to_bytes(text);
        for start in 0..=text.len() {
            if self.matches_at(&text, start, false)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// C++'s `regex_match`: all of <text> matches
    pub fn matches(&self, text: &str) -> Result<bool, TooComplex> {
        self.matches_at(&to_bytes(text), 0, true)
    }

    /// `__match_at_start`: does a part of <text> from <start> on match, or all of it if it <is_full>. Without groups the
    /// states go through the text side by side, with groups each goes on to its end, as in C++. All of them are followed
    /// after a match too, unless it is the longest: that counts for the number of steps
    fn matches_at(&self, text: &[u8], start: usize, is_full: bool) -> Result<bool, TooComplex> {
        let groups = LOOPS + 2 * self.loops;
        let stride = groups + 2 * self.groups;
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
            if steps % STEPS_PER_BYTE == 0 && steps / STEPS_PER_BYTE >= text.len() - start {
                return Err(TooComplex);
            }
            let state = &mut states[base..base + stride];
            let at = state[AT];
            let node = &self.nodes[state[NODE]];
            let mut consumed = 0;
            let is_next = match &node.step {
                Step::End => {
                    if !is_full || at == text.len() {
                        is_match = true;
                        if at == text.len() {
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
                    state[turns] = if is_repeat { state[turns] + 1 } else { 0 };
                    let may_leave = state[turns] >= *min;
                    // a turn that took nothing is the last one
                    let may_turn =
                        state[turns] < *max && !(is_repeat && may_leave && state[turn_at] == at);
                    let mut turn = base;
                    if may_leave {
                        state[NODE] = node.second;
                        if !may_turn {
                            continue;
                        }
                        turn = copy(states, free, base, stride);
                        queue.push_back(turn);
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
            if consumed == 1 && self.groups == 0 {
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
    rest: &'a [u8],
    nodes: Vec<Node>,
    /// The last node, whose `first` is the end of the expression
    end: usize,
    /// Groups that are open, all so far, and loops
    open: usize,
    groups: usize,
    loops: usize,
}

impl Parser<'_> {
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
    }

    /// Parts with '|' between them, none of them empty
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
        let mut parts = 0;
        while self.part()? {
            parts += 1;
        }
        (parts > 0).then_some(())
    }

    /// One character, set, anchor or group and how often it repeats. False when there is none here
    fn part(&mut self) -> Option<bool> {
        let (start, groups) = (self.end, self.groups);
        let Some((&byte, after)) = self.rest.split_first() else {
            return Some(false);
        };
        match byte {
            b'*' | b'+' | b'?' | b'{' | b'|' => return Some(false),
            b')' if self.open > 0 => return Some(false),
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
                    b'1'..=b'9' if usize::from(escaped - b'0') <= self.groups => {
                        self.push(Step::Again(usize::from(escaped - b'1')));
                    }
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
        self.repeat(start, groups)?;
        Some(true)
    }

    /// '*', '+', '?' or numbers in braces, once at most
    fn repeat(&mut self, start: usize, groups: usize) -> Option<()> {
        let (min, max) = if self.take(b'*') {
            (0, usize::MAX)
        } else if self.take(b'+') {
            (1, usize::MAX)
        } else if self.take(b'?') {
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
            (min, max)
        } else {
            return Some(());
        };
        self.push_loop(start, groups, min, max);
        Some(())
    }

    /// `__parse_DUP_COUNT`, with the limits of an int
    fn number(&mut self) -> Option<usize> {
        let digits = self.rest.iter().take_while(|b| b.is_ascii_digit()).count();
        let (number, after) = self.rest.split_at(digits);
        self.rest = after;
        let (first, others) = number.split_first()?;
        others.iter().try_fold(usize::from(first - b'0'), |n, b| {
            (n < i32::MAX as usize / 10).then(|| n * 10 + usize::from(b - b'0'))
        })
    }

    /// A set after its '['
    fn set(&mut self) -> Option<[u128; 2]> {
        let mut set = [0u128; 2];
        let mut add = |byte: u8| set[usize::from(byte >> 7)] |= 1 << (byte & 127);
        let is_negated = self.take(b'^');
        if self.take(b']') {
            add(b']');
        }
        while !self.take(b']') {
            match self.rest {
                [b'[', b':', ..] => {
                    let name = self.name()?.to_ascii_lowercase();
                    let is_in = CLASSES
                        .iter()
                        .find(|(class, _)| class.as_bytes() == name)?
                        .1;
                    (0..128).filter(is_in).for_each(&mut add);
                }
                [b'[', b'=', ..] => add(self.character()?),
                _ => {
                    let from = self.member()?;
                    match self.rest {
                        [b'-', end, ..] if *end != b']' => {
                            self.rest = &self.rest[1..];
                            let to = self.member()?;
                            if to < from {
                                return None;
                            }
                            (from..=to).for_each(&mut add);
                        }
                        _ => add(from),
                    }
                }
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
        match self.name()? {
            [byte] => Some(*byte),
            name => Some(NAMES.iter().find(|(long, _)| long.as_bytes() == name)?.1),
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

/// The characters that have a name in C++'s library.
#[rustfmt::skip]
const NAMES: &[(&str, u8)] = &[
    ("alert", 7), ("backspace", 8), ("tab", 9),
    ("newline", 10), ("vertical-tab", 11), ("form-feed", 12), ("carriage-return", 13),
    ("space", b' '), ("exclamation-mark", b'!'), ("quotation-mark", b'"'), ("number-sign", b'#'),
    ("dollar-sign", b'$'), ("percent-sign", b'%'), ("ampersand", b'&'), ("apostrophe", b'\''),
    ("left-parenthesis", b'('), ("right-parenthesis", b')'), ("asterisk", b'*'), ("plus-sign", b'+'),
    ("comma", b','), ("hyphen", b'-'), ("hyphen-minus", b'-'), ("period", b'.'), ("full-stop", b'.'),
    ("slash", b'/'), ("solidus", b'/'), ("zero", b'0'), ("one", b'1'), ("two", b'2'), ("three", b'3'),
    ("four", b'4'), ("five", b'5'), ("six", b'6'), ("seven", b'7'), ("eight", b'8'), ("nine", b'9'),
    ("colon", b':'), ("semicolon", b';'), ("less-than-sign", b'<'), ("equals-sign", b'='),
    ("greater-than-sign", b'>'), ("question-mark", b'?'), ("commercial-at", b'@'), ("left-square-bracket", b'['),
    ("backslash", b'\\'), ("reverse-solidus", b'\\'), ("right-square-bracket", b']'), ("circumflex", b'^'),
    ("circumflex-accent", b'^'), ("underscore", b'_'), ("low-line", b'_'), ("grave-accent", b'`'),
    ("left-brace", b'{'), ("left-curly-bracket", b'{'), ("vertical-line", b'|'), ("right-brace", b'}'),
    ("right-curly-bracket", b'}'), ("tilde", b'~'),
];
