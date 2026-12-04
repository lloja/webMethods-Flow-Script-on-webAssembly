//! A small backtracking regular-expression engine for `useRegex`, compiled in only with the
//! `regex` Cargo feature so that the default `.wasm` stays small.
//!
//! Supported (Java syntax): literals, `.`, `[...]` classes with ranges and `^`, the escapes
//! `\d \D \w \W \s \S \b \B \n \t \r \f` and escaped punctuation, anchors `^` and `$`, groups
//! `( )` and `(?: )`, alternation `|`, and the quantifiers `* + ? {n} {n,} {n,m}`, each with a
//! lazy `?` form.
//!
//! Rejected with an error: back-references, look-around, flags such as `(?i)`, named groups,
//! possessive quantifiers, `\p{...}` and nested classes. Matching stops with an error once a
//! step or depth limit is hit, so a bad pattern cannot hang the host.

use crate::error::FlowError;

/// Maximum number of matcher steps for one search.
const MAX_STEPS: usize = 2_000_000;
/// Maximum nesting of the matcher (groups and repeated groups), to protect the Wasm stack.
const MAX_DEPTH: usize = 1_500;
/// Maximum nesting of parentheses in a pattern.
const MAX_NESTING: usize = 64;

#[derive(Debug, Clone)]
enum ClassItem {
    Ch(char),
    Range(char, char),
    /// `\d`, `\w`, `\s` (false) or `\D`, `\W`, `\S` (true).
    Digit(bool),
    Word(bool),
    Space(bool),
}

#[derive(Debug, Clone)]
struct Class {
    items: Vec<ClassItem>,
    negated: bool,
}

impl Class {
    fn matches(&self, c: char) -> bool {
        let hit = self.items.iter().any(|item| match item {
            ClassItem::Ch(x) => *x == c,
            ClassItem::Range(a, b) => (*a..=*b).contains(&c),
            ClassItem::Digit(neg) => c.is_ascii_digit() != *neg,
            ClassItem::Word(neg) => is_word(c) != *neg,
            ClassItem::Space(neg) => is_space(c) != *neg,
        });
        hit != self.negated
    }
}

#[derive(Debug, Clone)]
enum Node {
    Char(char),
    Any,
    Class(Class),
    Start,
    End,
    /// `\b` (false) or `\B` (true).
    WordBoundary(bool),
    Group(Box<Node>, Option<usize>),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat {
        node: Box<Node>,
        min: usize,
        max: Option<usize>,
        greedy: bool,
    },
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// A compiled regular expression.
#[derive(Debug, Clone)]
pub struct Regex {
    root: Node,
    groups: usize,
}

/// One match: the span of the whole match and of each capture group.
#[derive(Debug, Clone)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    /// Index 0 is the whole match.
    pub groups: Vec<Option<(usize, usize)>>,
}

type Caps = Vec<Option<(usize, usize)>>;

struct Budget {
    steps: usize,
    depth: usize,
    exceeded: bool,
}

type Cont<'a> = &'a mut dyn FnMut(usize, &mut Caps, &mut Budget) -> bool;

fn syntax(msg: impl Into<String>) -> FlowError {
    FlowError::service(format!("Invalid regular expression: {}", msg.into()))
}

// ----- parser --------------------------------------------------------------------------------

struct Parser {
    chars: Vec<char>,
    pos: usize,
    groups: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn alternation(&mut self, nesting: usize) -> Result<Node, FlowError> {
        if nesting > MAX_NESTING {
            return Err(syntax("groups are nested too deeply"));
        }
        let mut alts = vec![self.concat(nesting)?];
        while self.eat('|') {
            alts.push(self.concat(nesting)?);
        }
        Ok(if alts.len() == 1 {
            alts.remove(0)
        } else {
            Node::Alt(alts)
        })
    }

    fn concat(&mut self, nesting: usize) -> Result<Node, FlowError> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.atom(nesting)?;
            items.push(self.quantified(atom)?);
        }
        Ok(Node::Concat(items))
    }

    fn quantified(&mut self, atom: Node) -> Result<Node, FlowError> {
        let (min, max) = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let close = self.chars[self.pos..]
                    .iter()
                    .position(|&c| c == '}')
                    .ok_or_else(|| syntax("unclosed '{'"))?;
                let body: String = self.chars[self.pos + 1..self.pos + close].iter().collect();
                let bad = || syntax(format!("bad repetition '{{{body}}}'"));
                let (lo, hi) = match body.split_once(',') {
                    None => {
                        let n = body.trim().parse::<usize>().map_err(|_| bad())?;
                        (n, Some(n))
                    }
                    Some((lo, hi)) if hi.trim().is_empty() => {
                        (lo.trim().parse().map_err(|_| bad())?, None)
                    }
                    Some((lo, hi)) => (
                        lo.trim().parse().map_err(|_| bad())?,
                        Some(hi.trim().parse().map_err(|_| bad())?),
                    ),
                };
                if hi.is_some_and(|h| h < lo) || lo > 1000 || hi.is_some_and(|h| h > 1000) {
                    return Err(bad());
                }
                self.pos += close;
                (lo, hi)
            }
            _ => return Ok(atom),
        };
        self.pos += 1;
        if self.peek() == Some('+') {
            return Err(syntax("possessive quantifiers are not supported"));
        }
        let greedy = !self.eat('?');
        if matches!(atom, Node::Start | Node::End | Node::WordBoundary(_)) {
            return Err(syntax("nothing to repeat"));
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    fn atom(&mut self, nesting: usize) -> Result<Node, FlowError> {
        let c = self
            .peek()
            .ok_or_else(|| syntax("unexpected end of pattern"))?;
        self.pos += 1;
        match c {
            '.' => Ok(Node::Any),
            '^' => Ok(Node::Start),
            '$' => Ok(Node::End),
            '(' => {
                let capture = if self.eat('?') {
                    if self.eat(':') {
                        None
                    } else {
                        return Err(syntax(
                            "look-around, flags and named groups are not supported",
                        ));
                    }
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                let inner = self.alternation(nesting + 1)?;
                if !self.eat(')') {
                    return Err(syntax("unclosed group"));
                }
                Ok(Node::Group(Box::new(inner), capture))
            }
            ')' => Err(syntax("unmatched ')'")),
            '[' => self.class(),
            '*' | '+' | '?' => Err(syntax(format!("nothing to repeat before '{c}'"))),
            '\\' => self.escape(false).map(|e| match e {
                Esc::Char(c) => Node::Char(c),
                Esc::Item(item) => Node::Class(Class {
                    items: vec![item],
                    negated: false,
                }),
                Esc::Boundary(neg) => Node::WordBoundary(neg),
            }),
            c => Ok(Node::Char(c)),
        }
    }

    fn escape(&mut self, in_class: bool) -> Result<Esc, FlowError> {
        let c = self
            .peek()
            .ok_or_else(|| syntax("a pattern cannot end with '\\'"))?;
        self.pos += 1;
        Ok(match c {
            'd' => Esc::Item(ClassItem::Digit(false)),
            'D' => Esc::Item(ClassItem::Digit(true)),
            'w' => Esc::Item(ClassItem::Word(false)),
            'W' => Esc::Item(ClassItem::Word(true)),
            's' => Esc::Item(ClassItem::Space(false)),
            'S' => Esc::Item(ClassItem::Space(true)),
            'b' if !in_class => Esc::Boundary(false),
            'B' if !in_class => Esc::Boundary(true),
            'n' => Esc::Char('\n'),
            't' => Esc::Char('\t'),
            'r' => Esc::Char('\r'),
            'f' => Esc::Char('\u{c}'),
            '0'..='9' => {
                return Err(syntax(
                    "back-references and octal escapes are not supported",
                ))
            }
            'p' | 'P' | 'Q' | 'E' | 'k' | 'A' | 'z' | 'Z' | 'G' | 'u' | 'x' | 'R' | 'X' | 'h'
            | 'H' | 'v' | 'V' => {
                return Err(syntax(format!("the escape '\\{c}' is not supported")))
            }
            c if c.is_ascii_alphabetic() => return Err(syntax(format!("unknown escape '\\{c}'"))),
            c => Esc::Char(c),
        })
    }

    fn class(&mut self) -> Result<Node, FlowError> {
        let negated = self.eat('^');
        let mut items = Vec::new();
        let mut first = true;
        loop {
            let c = self.peek().ok_or_else(|| syntax("unclosed '['"))?;
            self.pos += 1;
            if c == ']' && !first {
                break;
            }
            first = false;
            let lo = match c {
                '[' => return Err(syntax("nested character classes are not supported")),
                '&' if self.peek() == Some('&') => {
                    return Err(syntax("class intersection is not supported"))
                }
                '\\' => match self.escape(true)? {
                    Esc::Item(item) => {
                        items.push(item);
                        continue;
                    }
                    Esc::Char(c) => c,
                    Esc::Boundary(_) => unreachable!("boundaries are not escapes inside a class"),
                },
                c => c,
            };
            // A range `a-z`, unless the dash is the last character of the class.
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&n| n != ']') {
                self.pos += 1;
                let hi = match self.peek() {
                    Some('\\') => {
                        self.pos += 1;
                        match self.escape(true)? {
                            Esc::Char(c) => c,
                            _ => return Err(syntax("a range cannot end with a class escape")),
                        }
                    }
                    Some(c) => {
                        self.pos += 1;
                        c
                    }
                    None => return Err(syntax("unclosed '['")),
                };
                if hi < lo {
                    return Err(syntax(format!("illegal range '{lo}-{hi}'")));
                }
                items.push(ClassItem::Range(lo, hi));
            } else {
                items.push(ClassItem::Ch(lo));
            }
        }
        Ok(Node::Class(Class { items, negated }))
    }
}

enum Esc {
    Char(char),
    Item(ClassItem),
    Boundary(bool),
}

// ----- matcher -------------------------------------------------------------------------------

/// The single character a node matches, for the fast path of repeated single-character nodes.
fn single(n: &Node, c: char) -> Option<bool> {
    match n {
        Node::Char(x) => Some(*x == c),
        Node::Any => Some(c != '\n'),
        Node::Class(cls) => Some(cls.matches(c)),
        _ => None,
    }
}

impl Regex {
    /// Compiles a pattern.
    pub fn new(pattern: &str) -> Result<Regex, FlowError> {
        let mut p = Parser {
            chars: pattern.chars().collect(),
            pos: 0,
            groups: 0,
        };
        let root = p.alternation(0)?;
        if p.pos < p.chars.len() {
            return Err(syntax("unmatched ')'"));
        }
        Ok(Regex {
            root,
            groups: p.groups,
        })
    }

    /// The first match starting at or after `from`.
    pub fn find_at(&self, text: &[char], from: usize) -> Result<Option<Match>, FlowError> {
        let mut budget = Budget {
            steps: 0,
            depth: 0,
            exceeded: false,
        };
        for start in from..=text.len() {
            let mut caps: Caps = vec![None; self.groups + 1];
            let mut end = None;
            let hit = self.m(
                &self.root,
                text,
                start,
                &mut caps,
                &mut budget,
                &mut |j, _, _| {
                    end = Some(j);
                    true
                },
            );
            if hit {
                let end = end.unwrap_or(start);
                caps[0] = Some((start, end));
                return Ok(Some(Match {
                    start,
                    end,
                    groups: caps,
                }));
            }
            if budget.exceeded {
                return Err(FlowError::service(
                    "The regular expression is too complex for this runtime (step limit reached)",
                ));
            }
        }
        Ok(None)
    }

    /// Replaces every match. `replacement` uses Java syntax: `$n` is a group, `\x` is a literal `x`.
    pub fn replace_all(&self, text: &str, replacement: &str) -> Result<String, FlowError> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut last = 0;
        let mut at = 0;
        while at <= chars.len() {
            let Some(m) = self.find_at(&chars, at)? else {
                break;
            };
            out.extend(&chars[last..m.start]);
            self.expand(replacement, &chars, &m, &mut out)?;
            last = m.end;
            at = if m.end == m.start {
                if m.end < chars.len() {
                    out.push(chars[m.end]);
                }
                last = (m.end + 1).min(chars.len());
                m.end + 1
            } else {
                m.end
            };
        }
        out.extend(&chars[last.min(chars.len())..]);
        Ok(out)
    }

    fn expand(
        &self,
        replacement: &str,
        text: &[char],
        m: &Match,
        out: &mut String,
    ) -> Result<(), FlowError> {
        let r: Vec<char> = replacement.chars().collect();
        let mut i = 0;
        while i < r.len() {
            match r[i] {
                '\\' => {
                    i += 1;
                    let c = r
                        .get(i)
                        .ok_or_else(|| syntax("character to be escaped is missing"))?;
                    out.push(*c);
                }
                '$' => {
                    let digit = r
                        .get(i + 1)
                        .and_then(|c| c.to_digit(10))
                        .ok_or_else(|| syntax("illegal group reference"))?
                        as usize;
                    // Like Java, take more digits while the group number still exists.
                    let mut n = digit;
                    i += 1;
                    while let Some(d) = r.get(i + 1).and_then(|c| c.to_digit(10)) {
                        let bigger = n * 10 + d as usize;
                        if bigger > self.groups {
                            break;
                        }
                        n = bigger;
                        i += 1;
                    }
                    if n > self.groups {
                        return Err(syntax(format!("No group {n}")));
                    }
                    if let Some((a, b)) = m.groups[n] {
                        out.extend(&text[a..b]);
                    }
                }
                c => out.push(c),
            }
            i += 1;
        }
        Ok(())
    }

    /// Splits around matches, like `String.split` without a limit: trailing empty strings are
    /// kept here and a match of zero width at the start produces no leading empty string.
    pub fn split(&self, text: &str) -> Result<Vec<String>, FlowError> {
        let chars: Vec<char> = text.chars().collect();
        let mut parts = Vec::new();
        let mut last = 0;
        let mut at = 0;
        while at <= chars.len() {
            let Some(m) = self.find_at(&chars, at)? else {
                break;
            };
            at = if m.end == m.start { m.end + 1 } else { m.end };
            if m.end == 0 {
                continue;
            }
            if m.start == m.end && m.start >= chars.len() {
                break;
            }
            parts.push(chars[last..m.start].iter().collect());
            last = m.end;
        }
        parts.push(chars[last..].iter().collect());
        Ok(parts)
    }

    fn m(&self, n: &Node, s: &[char], i: usize, caps: &mut Caps, b: &mut Budget, k: Cont) -> bool {
        b.steps += 1;
        if b.steps > MAX_STEPS || b.depth > MAX_DEPTH {
            b.exceeded = true;
            return false;
        }
        b.depth += 1;
        let r = self.step(n, s, i, caps, b, k);
        b.depth -= 1;
        r
    }

    fn step(
        &self,
        n: &Node,
        s: &[char],
        i: usize,
        caps: &mut Caps,
        b: &mut Budget,
        k: Cont,
    ) -> bool {
        match n {
            Node::Char(_) | Node::Any | Node::Class(_) => {
                s.get(i).is_some_and(|&c| single(n, c) == Some(true)) && k(i + 1, caps, b)
            }
            Node::Start => i == 0 && k(i, caps, b),
            Node::End => i == s.len() && k(i, caps, b),
            Node::WordBoundary(negated) => {
                let before = i > 0 && is_word(s[i - 1]);
                let after = s.get(i).is_some_and(|&c| is_word(c));
                ((before != after) != *negated) && k(i, caps, b)
            }
            Node::Group(inner, None) => self.m(inner, s, i, caps, b, k),
            Node::Group(inner, Some(g)) => {
                let old = caps[*g];
                let ok = self.m(inner, s, i, caps, b, &mut |j, c, bb| {
                    let prev = c[*g];
                    c[*g] = Some((i, j));
                    if k(j, c, bb) {
                        true
                    } else {
                        c[*g] = prev;
                        false
                    }
                });
                if !ok {
                    caps[*g] = old;
                }
                ok
            }
            Node::Concat(items) => self.seq(items, s, i, caps, b, k),
            Node::Alt(alts) => {
                for alt in alts {
                    if self.m(alt, s, i, caps, b, k) {
                        return true;
                    }
                    if b.exceeded {
                        return false;
                    }
                }
                false
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => {
                if single(node, ' ').is_some() {
                    return self.repeat_single(node, *min, *max, *greedy, s, i, caps, b, k);
                }
                self.repeat(node, *min, *max, *greedy, 0, s, i, caps, b, k)
            }
        }
    }

    fn seq(
        &self,
        items: &[Node],
        s: &[char],
        i: usize,
        caps: &mut Caps,
        b: &mut Budget,
        k: Cont,
    ) -> bool {
        match items.split_first() {
            None => k(i, caps, b),
            Some((head, rest)) => self.m(head, s, i, caps, b, &mut |j, c, bb| {
                self.seq(rest, s, j, c, bb, k)
            }),
        }
    }

    /// `x*` where `x` is one character wide: scan once, then try the counts in order.
    #[allow(clippy::too_many_arguments)]
    fn repeat_single(
        &self,
        node: &Node,
        min: usize,
        max: Option<usize>,
        greedy: bool,
        s: &[char],
        i: usize,
        caps: &mut Caps,
        b: &mut Budget,
        k: Cont,
    ) -> bool {
        let limit = max.unwrap_or(usize::MAX);
        let mut n = 0;
        while n < limit && s.get(i + n).is_some_and(|&c| single(node, c) == Some(true)) {
            n += 1;
        }
        if n < min {
            return false;
        }
        let counts: Box<dyn Iterator<Item = usize>> = if greedy {
            Box::new((min..=n).rev())
        } else {
            Box::new(min..=n)
        };
        for c in counts {
            b.steps += 1;
            if b.steps > MAX_STEPS {
                b.exceeded = true;
                return false;
            }
            if k(i + c, caps, b) {
                return true;
            }
            if b.exceeded {
                return false;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn repeat(
        &self,
        node: &Node,
        min: usize,
        max: Option<usize>,
        greedy: bool,
        count: usize,
        s: &[char],
        i: usize,
        caps: &mut Caps,
        b: &mut Budget,
        k: Cont,
    ) -> bool {
        if count < min {
            return self.m(node, s, i, caps, b, &mut |j, c, bb| {
                self.repeat(node, min, max, greedy, count + 1, s, j, c, bb, k)
            });
        }
        let more = max.is_none_or(|mx| count < mx);
        if greedy {
            // An iteration that matches nothing would loop for ever, so it is not taken.
            if more
                && self.m(node, s, i, caps, b, &mut |j, c, bb| {
                    j != i && self.repeat(node, min, max, greedy, count + 1, s, j, c, bb, k)
                })
            {
                return true;
            }
            !b.exceeded && k(i, caps, b)
        } else {
            if k(i, caps, b) {
                return true;
            }
            more && !b.exceeded
                && self.m(node, s, i, caps, b, &mut |j, c, bb| {
                    j != i && self.repeat(node, min, max, greedy, count + 1, s, j, c, bb, k)
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pat: &str, text: &str) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        let m = Regex::new(pat).unwrap().find_at(&chars, 0).unwrap()?;
        Some(chars[m.start..m.end].iter().collect())
    }

    fn replace(pat: &str, text: &str, with: &str) -> String {
        Regex::new(pat).unwrap().replace_all(text, with).unwrap()
    }

    #[test]
    fn literals_classes_and_anchors() {
        assert_eq!(find("b+", "aabbbc").as_deref(), Some("bbb"));
        assert_eq!(find("[a-c]+", "xxabcabd").as_deref(), Some("abcab"));
        assert_eq!(find("[^a-c]+", "abxyc").as_deref(), Some("xy"));
        assert_eq!(find(r"\d{2,3}", "a1b2345").as_deref(), Some("234"));
        assert_eq!(find(r"^\w+$", "hello_1").as_deref(), Some("hello_1"));
        assert_eq!(find(r"^\w+$", "hello 1"), None);
        assert_eq!(find(r"\bcat\b", "concat cat").as_deref(), Some("cat"));
        assert_eq!(find(r"a.c", "a\nc"), None);
        assert_eq!(find(r"[a\-z]+", "a-z").as_deref(), Some("a-z"));
        assert_eq!(find(r"[-a]+", "-a").as_deref(), Some("-a"));
        assert_eq!(find(r"[]a]+", "]a").as_deref(), Some("]a"));
    }

    #[test]
    fn groups_alternation_and_laziness() {
        assert_eq!(find("(ab|cd)+", "xabcdab").as_deref(), Some("abcdab"));
        assert_eq!(find("a.*b", "aXbYb").as_deref(), Some("aXbYb"));
        assert_eq!(find("a.*?b", "aXbYb").as_deref(), Some("aXb"));
        assert_eq!(find("(?:ab)?c", "abc").as_deref(), Some("abc"));
        assert_eq!(find("x*", "aaa").as_deref(), Some(""));
        assert_eq!(find("(a*)*b", "aaab").as_deref(), Some("aaab"));
        assert_eq!(find("(a|ab)(c|bcd)(d*)", "abcd").as_deref(), Some("abcd"));
    }

    #[test]
    fn replace_uses_java_group_syntax() {
        assert_eq!(replace(r"\s+", "a  b \t c", " "), "a b c");
        assert_eq!(replace(r"(\w+)@(\w+)", "me@host", "$2:$1"), "host:me");
        assert_eq!(replace(r"x*", "abc", "-"), "-a-b-c-");
        assert_eq!(replace(r"a", "banana", r"\$"), "b$n$n$");
        assert_eq!(replace(r"(a)", "a", "$10"), "a0");
        assert!(Regex::new("(a)").unwrap().replace_all("a", "$2").is_err());
    }

    #[test]
    fn split_follows_string_split() {
        let sp = |p: &str, t: &str| Regex::new(p).unwrap().split(t).unwrap();
        assert_eq!(sp(r"\s*,\s*", "a , b,c"), vec!["a", "b", "c"]);
        assert_eq!(sp(",", "a,,b"), vec!["a", "", "b"]);
        assert_eq!(sp("", "abc"), vec!["a", "b", "c"]);
        assert_eq!(sp(",", ",a"), vec!["", "a"]);
    }

    #[test]
    fn unsupported_syntax_is_an_error() {
        for bad in [
            r"(a)\1", "(?=a)", "(?i)a", "a++", "[a", "(a", "a)", "*a", r"\p{L}", "a{2,1}", "[z-a]",
            "[[a]]",
        ] {
            assert!(Regex::new(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn catastrophic_patterns_stop_with_an_error() {
        let re = Regex::new("(a*)*b").unwrap();
        let text: Vec<char> = "a".repeat(40).chars().collect();
        assert!(re.find_at(&text, 0).is_err());
    }

    #[test]
    fn long_inputs_do_not_overflow_the_stack() {
        let text = "a".repeat(100_000);
        assert_eq!(find("a*", &text).map(|s| s.len()), Some(100_000));
        assert_eq!(replace("a", &text, "b").len(), 100_000);
    }
}
