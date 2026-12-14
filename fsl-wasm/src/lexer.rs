use crate::error::FlowError;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    /// Any word, including FSL keywords. The parser decides what a word means from context,
    /// because the grammar lets most keywords double as identifiers.
    Ident(String),
    Str(String),
    Int(String),
    Float(String),
    /// `%name%` pipeline substitution token. Holds the name without the percent signs.
    Subst(String),
    /// `$name` special variable. Holds the name including the dollar sign.
    Special(String),
    LBrace,
    RBrace,
    LPar,
    RPar,
    LBrack,
    RBrack,
    Colon,
    Semi,
    Comma,
    Dot,
    Arrow,
    Assign,
    Slash,
    Plus,
    Minus,
    Star,
    Pct,
    EqEq,
    Neq,
    Lt,
    Gt,
    Lte,
    Gte,
    AndAnd,
    OrOr,
    Bang,
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    pub col: usize,
}

struct Lexer<'a> {
    src: &'a str,
    chars: Vec<char>,
    i: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    fn peek(&self, n: usize) -> Option<char> {
        self.chars.get(self.i + n).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.get(self.i).copied()?;
        self.i += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn starts_with(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(k, c)| self.peek(k) == Some(c))
    }

    fn err<T>(&self, msg: &str) -> Result<T, FlowError> {
        Err(FlowError::parse_with_source(
            self.src, self.line, self.col, msg,
        ))
    }

    fn skip_trivia(&mut self) -> Result<(), FlowError> {
        while let Some(c) = self.peek(0) {
            if c.is_whitespace() {
                self.bump();
            } else if self.starts_with("//") {
                while let Some(c) = self.peek(0) {
                    if c == '\n' {
                        break;
                    }
                    self.bump();
                }
            } else if self.starts_with("/*") {
                self.bump();
                self.bump();
                loop {
                    if self.peek(0).is_none() {
                        return self.err("unterminated block comment");
                    }
                    if self.starts_with("*/") {
                        self.bump();
                        self.bump();
                        break;
                    }
                    self.bump();
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    fn string(&mut self) -> Result<String, FlowError> {
        self.bump(); // opening quote
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return self.err("unterminated string literal"),
                Some('"') => return Ok(s),
                Some('\\') => match self.bump() {
                    None => return self.err("unterminated string literal"),
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('r') => s.push('\r'),
                    Some('"') => s.push('"'),
                    Some('\\') => s.push('\\'),
                    Some(other) => {
                        s.push('\\');
                        s.push(other);
                    }
                },
                Some(c) => s.push(c),
            }
        }
    }

    fn text_block(&mut self) -> Result<String, FlowError> {
        for _ in 0..3 {
            self.bump();
        }
        let mut s = String::new();
        loop {
            if self.peek(0).is_none() {
                return self.err("unterminated text block");
            }
            if self.starts_with("\"\"\"") {
                for _ in 0..3 {
                    self.bump();
                }
                return Ok(s);
            }
            if let Some(c) = self.bump() {
                s.push(c);
            }
        }
    }

    fn number(&mut self) -> Tok {
        let mut s = String::new();
        while let Some(c) = self.peek(0).filter(|c| c.is_ascii_digit()) {
            s.push(c);
            self.bump();
        }
        if self.peek(0) == Some('.') && self.peek(1).is_some_and(|d| d.is_ascii_digit()) {
            s.push('.');
            self.bump();
            while let Some(c) = self.peek(0).filter(|c| c.is_ascii_digit()) {
                s.push(c);
                self.bump();
            }
            Tok::Float(s)
        } else {
            Tok::Int(s)
        }
    }

    fn ident(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek(0).filter(|c| is_ident_char(*c)) {
            s.push(c);
            self.bump();
        }
        // Keywords that contain a hyphen.
        let extra = match s.as_str() {
            "copy" if self.starts_with("-if-disabled") => Some("-if-disabled"),
            "copy" if self.starts_with("-if") && !self.peek(3).is_some_and(is_ident_char) => {
                Some("-if")
            }
            "invoke" if self.starts_with("-order") => Some("-order"),
            _ => None,
        };
        if let Some(extra) = extra {
            for _ in 0..extra.chars().count() {
                self.bump();
            }
            s.push_str(extra);
        }
        s
    }

    /// Tries to read `%name%` or `%$name%`; returns `None` (consuming nothing) if it is a
    /// plain percent sign.
    fn substitution(&mut self) -> Option<String> {
        let mut k = 1;
        if self.peek(1) == Some('$') {
            k = 2;
        }
        if !self.peek(k).is_some_and(is_ident_start) {
            return None;
        }
        let mut j = k;
        while self.peek(j).is_some_and(is_ident_char) {
            j += 1;
        }
        if self.peek(j) != Some('%') {
            return None;
        }
        let name: String = self.chars[self.i + 1..self.i + j].iter().collect();
        for _ in 0..=j {
            self.bump();
        }
        Some(name)
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Tokens of one segment of a backtick path: `locks[0]` gives name, `[`, `0`, `]`; an index
/// that is `$name` gives a special variable. Anything else stays one identifier.
fn backtick_segment(seg: &str) -> Vec<Tok> {
    if let Some((name, rest)) = seg.split_once('[') {
        if let Some(idx) = rest.strip_suffix(']') {
            let idx_tok = if !idx.is_empty() && idx.chars().all(|c| c.is_ascii_digit()) {
                Some(Tok::Int(idx.to_string()))
            } else {
                idx.strip_prefix('$')
                    .filter(|n| {
                        n.chars().next().is_some_and(is_ident_start) && n.chars().all(is_ident_char)
                    })
                    .map(|_| Tok::Special(idx.to_string()))
            };
            if let (false, Some(idx_tok)) = (name.is_empty(), idx_tok) {
                return vec![
                    Tok::Ident(name.to_string()),
                    Tok::LBrack,
                    idx_tok,
                    Tok::RBrack,
                ];
            }
        }
    }
    vec![Tok::Ident(seg.to_string())]
}

pub fn lex(src: &str) -> Result<Vec<Token>, FlowError> {
    let mut lx = Lexer {
        src,
        chars: src.chars().collect(),
        i: 0,
        line: 1,
        col: 1,
    };
    let mut out = Vec::new();
    loop {
        lx.skip_trivia()?;
        let (line, col) = (lx.line, lx.col);
        let Some(c) = lx.peek(0) else {
            out.push(Token {
                tok: Tok::Eof,
                line,
                col,
            });
            return Ok(out);
        };
        let tok = if lx.starts_with("\"\"\"") {
            Tok::Str(lx.text_block()?)
        } else if c == '"' {
            Tok::Str(lx.string()?)
        } else if c.is_ascii_digit() {
            lx.number()
        } else if is_ident_start(c) {
            Tok::Ident(lx.ident())
        } else if c == '`' {
            lx.bump();
            let mut s = String::new();
            loop {
                match lx.bump() {
                    None => return lx.err("unterminated backtick identifier"),
                    Some('`') => break,
                    Some(ch) => s.push(ch),
                }
            }
            // `/body/bytes` in backticks is a whole path as one token; split it into segments.
            // A segment such as `locks[0]` or `rows[$iterationCount]` becomes name, `[`, index, `]`.
            if s.starts_with('/') && s.split('/').any(|p| !p.is_empty()) {
                let mut toks: Vec<Tok> = Vec::new();
                for seg in s.split('/').filter(|p| !p.is_empty()) {
                    if !toks.is_empty() {
                        toks.push(Tok::Slash);
                    }
                    toks.extend(backtick_segment(seg));
                }
                let last = toks.pop().expect("path has a segment");
                for tok in toks {
                    out.push(Token { tok, line, col });
                }
                last
            } else {
                Tok::Ident(s)
            }
        } else if c == '$' {
            lx.bump();
            if !lx.peek(0).is_some_and(is_ident_start) {
                return lx.err("expected a name after '$'");
            }
            let mut s = String::from("$");
            s.push_str(&lx.ident());
            Tok::Special(s)
        } else if c == '%' {
            match lx.substitution() {
                Some(name) => Tok::Subst(name),
                None => {
                    lx.bump();
                    Tok::Pct
                }
            }
        } else {
            let two = |a: char, b: char| c == a && lx.peek(1) == Some(b);
            let (tok, len) = if two('-', '-') && lx.peek(2) == Some('>') {
                (Tok::Arrow, 3) // the long arrow `-->` used with backtick paths
            } else if two('-', '>') {
                (Tok::Arrow, 2)
            } else if two('=', '=') {
                (Tok::EqEq, 2)
            } else if two('!', '=') || two('<', '>') {
                (Tok::Neq, 2) // `<>` is the alternative not-equals form
            } else if two('<', '=') {
                (Tok::Lte, 2)
            } else if two('>', '=') {
                (Tok::Gte, 2)
            } else if two('&', '&') {
                (Tok::AndAnd, 2)
            } else if two('|', '|') {
                (Tok::OrOr, 2)
            } else {
                let t = match c {
                    '{' => Tok::LBrace,
                    '}' => Tok::RBrace,
                    '(' => Tok::LPar,
                    ')' => Tok::RPar,
                    '[' => Tok::LBrack,
                    ']' => Tok::RBrack,
                    ':' => Tok::Colon,
                    ';' => Tok::Semi,
                    ',' => Tok::Comma,
                    '.' => Tok::Dot,
                    '=' => Tok::Assign,
                    '/' => Tok::Slash,
                    '+' => Tok::Plus,
                    '-' => Tok::Minus,
                    '*' => Tok::Star,
                    '<' => Tok::Lt,
                    '>' => Tok::Gt,
                    '!' => Tok::Bang,
                    '&' => Tok::AndAnd,
                    '|' => Tok::OrOr,
                    other => return lx.err(&format!("unexpected character '{other}'")),
                };
                (t, 1)
            };
            for _ in 0..len {
                lx.bump();
            }
            tok
        };
        out.push(Token { tok, line, col });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        lex(src).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn lexes_copy_if_and_arrow() {
        assert_eq!(
            toks("copy-if (a) b -> c;"),
            vec![
                Tok::Ident("copy-if".into()),
                Tok::LPar,
                Tok::Ident("a".into()),
                Tok::RPar,
                Tok::Ident("b".into()),
                Tok::Arrow,
                Tok::Ident("c".into()),
                Tok::Semi,
                Tok::Eof
            ]
        );
    }

    #[test]
    fn lexes_long_arrow_and_backtick_paths() {
        assert_eq!(
            toks("copy `/body/bytes` --> `/out`;"),
            vec![
                Tok::Ident("copy".into()),
                Tok::Ident("body".into()),
                Tok::Slash,
                Tok::Ident("bytes".into()),
                Tok::Arrow,
                Tok::Ident("out".into()),
                Tok::Semi,
                Tok::Eof
            ]
        );
        // A backtick name without a leading slash stays one identifier.
        assert_eq!(toks("`a/b`"), vec![Tok::Ident("a/b".into()), Tok::Eof]);
    }

    #[test]
    fn lexes_indexed_backtick_paths() {
        assert_eq!(
            toks("`/locks[0]/id`"),
            vec![
                Tok::Ident("locks".into()),
                Tok::LBrack,
                Tok::Int("0".into()),
                Tok::RBrack,
                Tok::Slash,
                Tok::Ident("id".into()),
                Tok::Eof
            ]
        );
        assert_eq!(
            toks("`/rows[$iterationCount]`"),
            vec![
                Tok::Ident("rows".into()),
                Tok::LBrack,
                Tok::Special("$iterationCount".into()),
                Tok::RBrack,
                Tok::Eof
            ]
        );
    }

    #[test]
    fn lexes_substitution_and_percent() {
        assert_eq!(
            toks("%a% % 2"),
            vec![
                Tok::Subst("a".into()),
                Tok::Pct,
                Tok::Int("2".into()),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn angle_brackets_form_not_equals() {
        assert_eq!(
            toks("a <> b"),
            vec![
                Tok::Ident("a".into()),
                Tok::Neq,
                Tok::Ident("b".into()),
                Tok::Eof
            ]
        );
        assert_eq!(toks("a != b"), toks("a <> b"));
        assert_eq!(toks("a < b").get(1), Some(&Tok::Lt));
        assert_eq!(toks("a <= b").get(1), Some(&Tok::Lte));
    }

    #[test]
    fn skips_comments_and_reads_strings() {
        assert_eq!(
            toks("// c\n/* x */ \"a\\\"b\""),
            vec![Tok::Str("a\"b".into()), Tok::Eof]
        );
    }

    #[test]
    fn backticks_become_identifiers() {
        assert_eq!(toks("`value`"), vec![Tok::Ident("value".into()), Tok::Eof]);
    }

    #[test]
    fn rejects_unterminated_string() {
        assert!(lex("\"abc").is_err());
    }
}
