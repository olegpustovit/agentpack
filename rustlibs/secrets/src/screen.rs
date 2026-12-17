use regex_automata::{
    hybrid::dfa,
    nfa::thompson::{
        pikevm::{Cache, PikeVM},
        Builder, State,
    },
    util::{captures::Captures, iter::Searcher},
    Input, Match, Span,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Range;

mod decode;

pub(super) const MAX_TEXT: usize = 32 * 1024;
const DFA_BYTES: usize = 64 * 1024;

type Requirement = (usize, Option<usize>, Option<usize>);
struct RuleSpec {
    pattern: Option<&'static str>,
    path_matches: bool,
    skip: bool,
    group: usize,
    entropy: f64,
    keywords: &'static [&'static str],
    allow: &'static [AllowSpec],
    required: &'static [Requirement],
}

#[derive(Clone, Copy)]
enum Target {
    Secret,
    Match,
    Line,
}
struct AllowSpec {
    and: bool,
    target: Target,
    regexes: &'static [&'static str],
    stopwords: &'static [&'static str],
}

include!("../gitleaks/rules.rs");

struct Regex {
    vm: PikeVM,
    cache: Cache,
    captures: Captures,
    dfa: Option<(dfa::DFA, dfa::Cache)>,
}

impl Regex {
    fn compile(pattern: &str, with_dfa: bool) -> Result<Self, String> {
        let vm = PikeVM::new(pattern).map_err(|e| format!("{pattern}: {e}"))?;
        let cache = vm_cache(&vm)?;
        let captures = vm.create_captures();
        let dfa = if with_dfa {
            Self::bounded_dfa(&vm)
        } else {
            None
        };
        Ok(Self {
            vm,
            cache,
            captures,
            dfa,
        })
    }

    fn bounded_dfa(vm: &PikeVM) -> Option<(dfa::DFA, dfa::Cache)> {
        let dfa = dfa::DFA::builder()
            .configure(
                dfa::Config::new()
                    .cache_capacity(DFA_BYTES)
                    .minimum_cache_clear_count(Some(0)),
            )
            .build_from_nfa(vm.get_nfa().clone())
            .ok()?;
        let mut cache = dfa.create_cache();
        let initial = dfa.start_state_forward(&mut cache, &Input::new("")).ok()?;
        let mut seen = BTreeSet::from([initial]);
        let mut pending = VecDeque::from([initial]);
        // Materialize the reachable forward states within the budget. Searches
        // then reuse the cache even when a warm call receives a different text.
        while let Some(state) = pending.pop_front() {
            if state.is_match() || state.is_dead() || state.is_quit() {
                continue;
            }
            for unit in dfa.byte_classes().representatives(..) {
                let Some(byte) = unit.as_u8() else { continue };
                let next = dfa.next_state(&mut cache, state, byte).ok()?;
                if seen.insert(next) {
                    pending.push_back(next);
                }
            }
            dfa.next_eoi_state(&mut cache, state).ok()?;
        }
        Some((dfa, cache))
    }

    fn find(&mut self, input: &Input<'_>) -> Option<Match> {
        if input.start() == 0 {
            if let Some((dfa, cache)) = &mut self.dfa {
                if matches!(
                    dfa.try_search_fwd(cache, &input.clone().earliest(true)),
                    Ok(None)
                ) {
                    return None;
                }
            }
        }
        self.vm.find(&mut self.cache, input.clone())
    }

    fn secret<'a>(&mut self, matched: &'a str, group: usize) -> Option<&'a str> {
        if self
            .captures
            .group_info()
            .group_len(regex_automata::PatternID::ZERO)
            <= 1
        {
            return Some(matched);
        }
        // Go searches the trimmed match again, with anchors relative to that slice.
        self.vm
            .captures(&mut self.cache, matched, &mut self.captures);
        if !self.captures.is_match() {
            return Some(matched);
        }
        if group > 0 {
            return (group < self.captures.group_len()).then(|| {
                self.captures
                    .get_group(group)
                    .map_or("", |span| &matched[span.range()])
            });
        }
        Some(
            (1..self.captures.group_len())
                .filter_map(|i| self.captures.get_group(i))
                .find(|span| !span.is_empty())
                .map_or(matched, |span| &matched[span.range()]),
        )
    }
}

// PikeVM's public cache initializes its state/slot tables eagerly but grows
// its epsilon stack on demand. A synthetic NFA primes that same cache once.
fn vm_cache(vm: &PikeVM) -> Result<Cache, String> {
    let bound = 1 + vm
        .get_nfa()
        .states()
        .iter()
        .map(|state| match state {
            State::Union { alternates } => alternates.len().saturating_sub(1),
            State::BinaryUnion { .. } | State::Capture { .. } => 1,
            _ => 0,
        })
        .sum::<usize>();
    let build = || -> Result<PikeVM, regex_automata::nfa::thompson::BuildError> {
        let mut builder = Builder::new();
        builder.start_pattern()?;
        let terminal = builder.add_match()?;
        let start = builder.add_union(vec![terminal; bound.max(2)])?;
        builder.finish_pattern(start)?;
        PikeVM::new_from_nfa(builder.build(start, start)?)
    };
    let primer = build().map_err(|e| e.to_string())?;
    let mut cache = primer.create_cache();
    primer.is_match(&mut cache, "");
    cache.reset(vm);
    Ok(cache)
}

struct Allow {
    spec: &'static AllowSpec,
    regexes: Vec<Regex>,
}

impl Allow {
    fn compile(specs: &'static [AllowSpec]) -> Result<Vec<Self>, String> {
        specs
            .iter()
            .map(|spec| {
                Ok(Self {
                    spec,
                    regexes: spec
                        .regexes
                        .iter()
                        .map(|pat| Regex::compile(pat, false))
                        .collect::<Result<_, _>>()?,
                })
            })
            .collect()
    }

    fn allows(&mut self, secret: &str, matched: &str, line: &[u8]) -> bool {
        let target = match self.spec.target {
            Target::Secret => secret.as_bytes(),
            Target::Match => matched.as_bytes(),
            Target::Line => line,
        };
        let checks = [
            (
                self.regexes.is_empty(),
                !target.is_empty()
                    && self
                        .regexes
                        .iter_mut()
                        .any(|re| re.vm.is_match(&mut re.cache, target)),
            ),
            (
                self.spec.stopwords.is_empty(),
                !secret.is_empty()
                    && self
                        .spec
                        .stopwords
                        .iter()
                        .any(|word| contains_lower(secret, word)),
            ),
        ];
        if self.spec.and {
            checks.into_iter().all(|(empty, matched)| empty || matched)
        } else {
            checks.into_iter().any(|(_, matched)| matched)
        }
    }
}

fn lower(c: char) -> char {
    if c == '\u{130}' {
        'i'
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

fn contains_lower(text: &str, word: &str) -> bool {
    word.is_empty()
        || text.char_indices().any(|(start, _)| {
            let mut tail = text[start..].chars().map(lower);
            word.chars().all(|c| tail.next() == Some(c))
        })
}

#[derive(Default)]
struct Node {
    next: BTreeMap<u8, usize>,
    fail: usize,
    terminal: bool,
    suffix: Option<usize>,
}

struct Prefilter {
    nodes: Vec<Node>,
    seen: Vec<bool>,
    rules: Vec<Vec<usize>>,
}

impl Prefilter {
    fn new() -> Self {
        let mut nodes = vec![Node::default()];
        let rules = RULES
            .iter()
            .map(|rule| {
                rule.keywords
                    .iter()
                    .map(|word| {
                        let mut state = 0;
                        for b in word.bytes() {
                            state = if let Some(&next) = nodes[state].next.get(&b) {
                                next
                            } else {
                                let next = nodes.len();
                                nodes[state].next.insert(b, next);
                                nodes.push(Node::default());
                                next
                            };
                        }
                        nodes[state].terminal = !word.is_empty();
                        state
                    })
                    .collect()
            })
            .collect();
        let mut queue: VecDeque<_> = nodes[0].next.values().copied().collect();
        while let Some(state) = queue.pop_front() {
            for (b, next) in std::mem::take(&mut nodes[state].next) {
                let fail = Self::step(&nodes, nodes[state].fail, b);
                nodes[next].fail = fail;
                nodes[next].suffix = if nodes[fail].terminal {
                    Some(fail)
                } else {
                    nodes[fail].suffix
                };
                queue.push_back(next);
                nodes[state].next.insert(b, next);
            }
        }
        Self {
            seen: vec![false; nodes.len()],
            nodes,
            rules,
        }
    }

    fn step(nodes: &[Node], mut state: usize, byte: u8) -> usize {
        loop {
            if let Some(&next) = nodes[state].next.get(&byte) {
                return next;
            }
            if state == 0 {
                return 0;
            }
            state = nodes[state].fail;
        }
    }

    fn scan(&mut self, text: &str) {
        self.seen.fill(false);
        let mut state = 0;
        let mut bytes = [0; 4];
        for c in text.chars().map(lower) {
            for &b in c.encode_utf8(&mut bytes).as_bytes() {
                state = Self::step(&self.nodes, state, b);
                // BobuSumisu reports the current terminal and only its nearest terminal suffix.
                if self.nodes[state].terminal {
                    self.seen[state] = true;
                }
                if let Some(suffix) = self.nodes[state].suffix {
                    self.seen[suffix] = true;
                }
            }
        }
    }

    fn matches(&self, id: usize) -> bool {
        self.rules[id].is_empty() || self.rules[id].iter().any(|&node| self.seen[node])
    }
}

struct Rule {
    re: Option<Regex>,
    allow: Vec<Allow>,
}

pub(super) struct Screen {
    prefilter: Prefilter,
    rules: Vec<Rule>,
    global: Vec<Allow>,
    decoder: decode::Decoder,
    decoded: Vec<u8>,
    segments: Vec<decode::Segment>,
    counts: Vec<char>,
}

impl Screen {
    pub(super) fn compile() -> Result<Self, String> {
        let rules = RULES
            .iter()
            .map(|spec| {
                Ok(Rule {
                    re: spec
                        .pattern
                        .map(|pat| Regex::compile(pat, true))
                        .transpose()?,
                    allow: Allow::compile(spec.allow)?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            prefilter: Prefilter::new(),
            rules,
            global: Allow::compile(GLOBAL)?,
            decoder: decode::Decoder::new()?,
            decoded: Vec::with_capacity(MAX_TEXT),
            segments: Vec::with_capacity(MAX_TEXT / 3),
            counts: Vec::with_capacity(MAX_TEXT),
        })
    }

    pub(super) fn matches(&mut self, input: &str) -> bool {
        let scan = &mut Scan {
            prefilter: &mut self.prefilter,
            rules: &mut self.rules,
            global: &mut self.global,
            counts: &mut self.counts,
        };
        // Dedupe only removes generic findings when a non-generic finding survives.
        // It cannot change whether the final result contains any finding.
        if scan.any(Pass {
            raw: input,
            current: input,
            segments: &[],
        }) {
            return true;
        }
        self.decoder
            .decode(input, &mut self.decoded, &mut self.segments);
        let matched = !self.segments.is_empty()
            && scan.any(Pass {
                raw: input,
                current: std::str::from_utf8(&self.decoded).expect("UTF-8 decoder"),
                segments: &self.segments,
            });
        super::wipe(&mut self.decoded);
        self.decoded.clear();
        self.segments.clear();
        matched
    }
}

struct Scan<'a> {
    prefilter: &'a mut Prefilter,
    rules: &'a mut [Rule],
    global: &'a mut [Allow],
    counts: &'a mut Vec<char>,
}

#[derive(Clone, Copy)]
struct Pass<'a> {
    raw: &'a str,
    current: &'a str,
    segments: &'a [decode::Segment],
}

#[derive(Clone, Copy)]
struct Location {
    line: usize,
    column: usize,
}

impl Scan<'_> {
    fn any(&mut self, pass: Pass<'_>) -> bool {
        self.prefilter.scan(pass.current);
        (0..RULES.len())
            .any(|id| !RULES[id].skip && self.prefilter.matches(id) && self.rule(pass, id, None))
    }

    fn rule(
        &mut self,
        pass: Pass<'_>,
        id: usize,
        proximity: Option<(Location, Requirement)>,
    ) -> bool {
        let spec = &RULES[id];
        if !spec.path_matches {
            return false;
        }
        if spec.pattern.is_none() {
            return pass.segments.is_empty();
        }
        let mut search = Searcher::new(Input::new(pass.current));
        while let Some(found) =
            search.advance(|input| Ok(self.rules[id].re.as_mut().unwrap().find(input)))
        {
            let matched = pass.current[found.range()].trim_matches('\n');
            let Some((position, line)) = pass.location(found.span(), matched.len()) else {
                continue;
            };
            if let Some((primary, (_, lines, columns))) = proximity {
                if lines.is_some_and(|max| position.line.abs_diff(primary.line) > max)
                    || columns.is_some_and(|max| position.column.abs_diff(primary.column) > max)
                {
                    continue;
                }
            }
            let rule = &mut self.rules[id];
            let Some(secret) = rule.re.as_mut().unwrap().secret(matched, spec.group) else {
                continue;
            };
            if spec.entropy != 0.0 && entropy(self.counts, secret) <= spec.entropy {
                continue;
            }
            if self
                .global
                .iter_mut()
                .chain(&mut rule.allow)
                .any(|a| a.allows(secret, matched, line))
            {
                continue;
            }
            // The inherited pass bypasses keyword and skip-report checks and does not recurse.
            if proximity.is_some()
                || spec
                    .required
                    .iter()
                    .all(|&req| self.rule(pass, req.0, Some((position, req))))
            {
                return true;
            }
        }
        false
    }
}

impl<'a> Pass<'a> {
    fn location(self, span: Span, trimmed: usize) -> Option<(Location, &'a [u8])> {
        if self.segments.is_empty() {
            let (loc, line) = location(self.raw.as_bytes(), span.start..span.start + trimmed);
            return Some((loc, line));
        }
        let mut overlap = self
            .segments
            .iter()
            .filter(|s| s.decoded.start <= span.end && span.start <= s.decoded.end);
        let first = overlap.next()?;
        let mut decoded = first.decoded.clone();
        let mut original = first.original(span);
        let mut contained = first.contains(span);
        for segment in overlap {
            decoded.end = segment.decoded.end;
            if !contained {
                let range = segment.original(span);
                if segment.contains(span) {
                    original = range;
                    contained = true;
                } else {
                    original = original.start.min(range.start)..original.end.max(range.end);
                }
            }
        }
        let current = self.current.as_bytes();
        let start = current[..=decoded.start]
            .iter()
            .rposition(|&b| b == b'\n')
            .unwrap_or(0);
        let end = current[decoded.end..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(current.len(), |i| decoded.end + i);
        let (loc, original_line) = location(self.raw.as_bytes(), original);
        Some((
            loc,
            if start == end {
                original_line
            } else {
                &current[start..end]
            },
        ))
    }
}

fn location(raw: &[u8], range: Range<usize>) -> (Location, &[u8]) {
    let mut previous = 0;
    let mut start = 0;
    let mut end = 0;
    let mut position = None;
    let mut line = 0;
    let newlines = raw
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| (b == b'\n').then_some(i));
    let mut newlines = newlines.peekable();
    let last = newlines.peek().is_none().then_some(raw.len());
    for (number, boundary) in newlines.chain(last).enumerate() {
        line = number;
        if previous <= range.start && range.start < boundary {
            position = Some(Location {
                line,
                column: range.start - previous + 1,
            });
            start = previous;
            end = boundary;
        }
        if previous < range.end && range.end <= boundary {
            end = boundary;
        }
        previous = boundary;
    }
    let position = position.unwrap_or_else(|| {
        end = range.end
            + raw[range.end..]
                .iter()
                .take_while(|&&b| !matches!(b, b'\n' | b'\r'))
                .count();
        Location {
            line: line + 1,
            column: range.start - previous + 1,
        }
    });
    (position, &raw[start..end.max(range.end)])
}

fn entropy(counts: &mut Vec<char>, secret: &str) -> f64 {
    counts.extend(secret.chars());
    counts.sort_unstable();
    let inverse = 1.0 / secret.len() as f64;
    let result = counts
        .chunk_by(|a, b| a == b)
        .map(|run| {
            let freq = run.len() as f64 * inverse;
            -(freq * freq.log2())
        })
        .sum();
    for c in counts.iter_mut() {
        unsafe { std::ptr::write_volatile(c, '\0') }
    }
    counts.clear();
    result
}
