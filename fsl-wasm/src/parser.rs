use serde_json::{Map, Number, Value};

use crate::ast::*;
use crate::error::FlowError;
use crate::lexer::{lex, Tok, Token};

const STEP_KEYWORDS: &[&str] = &[
    "INVOKE",
    "TRANSFORM",
    "MAP",
    "LOOP",
    "SEQUENCE",
    "BRANCH",
    "REPEAT",
    "TRY",
    "EXIT",
    "DO",
    "IF",
    "SWITCH",
    "WHILE",
    "CONTINUE",
    "BREAK",
];

/// Names that can start a `name: value` step property.
const PROP_NAMES: &[&str] = &[
    "comment",
    "scope",
    "timeout",
    "label",
    "disabled",
    "exitOn",
    "count",
    "repeatInterval",
    "repeatOn",
    "maxIteration",
    "inputArray",
    "outputArray",
    "maxThreads",
    "parallelErrorHandling",
    "switch",
    "evaluateLabels",
    "signal",
    "exitFrom",
    "failureName",
    "failureInstance",
    "failureMessage",
    "failures",
    "selection",
    "validateInput",
    "validateOutput",
    "mode",
    "invoke-order",
    "copyMode",
    "inArray",
    "outArray",
    "cardinality",
    "condition",
];

const TIME_UNITS: &[&str] = &["ms", "s", "m", "h", "d"];

/// Deepest nesting of steps (`MAP`, `IF`, `TRY`, ...) the parser accepts. The parser, the
/// interpreter and the drop of the tree all recurse, and a WebAssembly stack is only 1 MiB, so
/// deeper input is a parse error instead of a stack overflow. Real flows nest about ten levels.
pub const MAX_STEP_DEPTH: usize = 32;

/// Deepest nesting of one expression (parentheses, unary operators, and the length of a chain
/// like `a + b + c`, which makes a left-deep tree). Same reason as [`MAX_STEP_DEPTH`].
pub const MAX_EXPR_DEPTH: usize = 128;

/// Parses a complete `.flow` file.
pub fn parse(src: &str) -> Result<Service, FlowError> {
    let mut p = Parser::new(src)?;
    p.service()
}

/// Parses a single expression, used for `BRANCH` labels when `evaluateLabels` is true.
pub fn parse_expression(src: &str) -> Result<Expr, FlowError> {
    let mut p = Parser::new(src)?;
    let e = p.expr()?;
    if *p.peek() != Tok::Eof {
        return p.err("unexpected text after the expression");
    }
    Ok(e)
}

#[derive(Default)]
struct Props(Vec<(String, Expr)>);

impl Props {
    fn take(&mut self, name: &str) -> Option<Expr> {
        let i = self.0.iter().position(|(n, _)| n == name)?;
        Some(self.0.remove(i).1)
    }

    fn lit_str(&self, name: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, e)| match e {
                Expr::Lit(Value::String(s)) => Some(s.clone()),
                _ => None,
            })
    }

    fn lit_bool(&self, name: &str) -> bool {
        self.0
            .iter()
            .any(|(n, e)| n == name && matches!(e, Expr::Lit(Value::Bool(true))))
    }
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    /// Current step nesting, limited by [`MAX_STEP_DEPTH`].
    step_depth: usize,
    /// Current expression depth, limited by [`MAX_EXPR_DEPTH`].
    expr_depth: usize,
    /// Number of enclosing `DO` and `WHILE` bodies. `BREAK` and `CONTINUE` need at least one,
    /// like the Integration Server transpiler, which does not count `LOOP` or `REPEAT`.
    loop_depth: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Result<Self, FlowError> {
        Ok(Parser {
            src,
            toks: lex(src)?,
            pos: 0,
            step_depth: 0,
            expr_depth: 0,
            loop_depth: 0,
        })
    }

    // ----- token helpers -------------------------------------------------------------------

    fn peek(&self) -> &Tok {
        &self.toks[self.pos.min(self.toks.len() - 1)].tok
    }

    fn peek_at(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T, FlowError> {
        let t = &self.toks[self.pos.min(self.toks.len() - 1)];
        Err(FlowError::parse_with_source(self.src, t.line, t.col, msg))
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.peek() == tok {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, tok: Tok, what: &str) -> Result<(), FlowError> {
        if *self.peek() == tok {
            self.bump();
            Ok(())
        } else {
            self.err(format!("expected {what}, found {}", describe(self.peek())))
        }
    }

    fn is_ident(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == kw)
    }

    fn eat_ident(&mut self, kw: &str) -> bool {
        if self.is_ident(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self, kw: &str) -> Result<(), FlowError> {
        if self.eat_ident(kw) {
            Ok(())
        } else {
            self.err(format!("expected '{kw}', found {}", describe(self.peek())))
        }
    }

    fn ident(&mut self) -> Result<String, FlowError> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            other => self.err(format!("expected a name, found {}", describe(&other))),
        }
    }

    fn at_step(&self) -> bool {
        matches!(self.peek(), Tok::Ident(s) if STEP_KEYWORDS.contains(&s.as_str()))
    }

    // ----- service -------------------------------------------------------------------------

    fn service(&mut self) -> Result<Service, FlowError> {
        if self.eat_ident("interface") {
            self.qualified_name()?;
            self.eat(&Tok::Semi);
        }
        self.expect_ident("service")?;
        let name = self.qualified_name()?;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        if self.eat(&Tok::LPar) {
            self.signature(&mut inputs, &mut outputs)?;
        }
        if self.eat_ident("properties") {
            self.expect(Tok::LBrace, "'{'")?;
            self.skip_block()?;
        }
        self.expect(Tok::LBrace, "'{' to start the service body")?;
        let body = self.steps()?;
        self.expect(Tok::RBrace, "'}' to end the service body")?;
        self.eat(&Tok::Semi);
        if *self.peek() != Tok::Eof {
            return self.err("unexpected content after the service body");
        }
        Ok(Service {
            name,
            inputs,
            outputs,
            body,
        })
    }

    /// `a.b.c` or `a.b:c`; returns the last segment.
    fn qualified_name(&mut self) -> Result<String, FlowError> {
        let mut last = self.ident()?;
        loop {
            if self.eat(&Tok::Dot) || self.eat(&Tok::Colon) {
                last = self.ident()?;
            } else {
                return Ok(last);
            }
        }
    }

    /// `pub.string:concat`, returned as the full text.
    fn service_ref(&mut self) -> Result<String, FlowError> {
        let mut full = self.ident()?;
        while self.eat(&Tok::Dot) {
            full.push('.');
            full.push_str(&self.ident()?);
        }
        self.expect(Tok::Colon, "':' in the service name")?;
        full.push(':');
        full.push_str(&self.ident()?);
        Ok(full)
    }

    fn signature(
        &mut self,
        inputs: &mut Vec<String>,
        outputs: &mut Vec<String>,
    ) -> Result<(), FlowError> {
        loop {
            if self.eat(&Tok::RPar) {
                return Ok(());
            }
            let which = self.ident()?;
            if which != "input" && which != "output" {
                return self.err(format!("expected 'input' or 'output', found '{which}'"));
            }
            self.expect(Tok::LBrace, "'{'")?;
            let names = self.param_names()?;
            if which == "input" {
                inputs.extend(names);
            } else if which == "output" {
                outputs.extend(names);
            }
            self.eat(&Tok::Semi);
        }
    }

    /// Reads the top level field names of a signature block, then consumes its closing brace.
    fn param_names(&mut self) -> Result<Vec<String>, FlowError> {
        let mut names = Vec::new();
        let mut cur: Vec<String> = Vec::new();
        let mut depth = 0usize;
        loop {
            match self.bump() {
                Tok::Eof => return self.err("unterminated signature block"),
                Tok::LBrace | Tok::LPar | Tok::LBrack => depth += 1,
                Tok::RPar | Tok::RBrack => depth = depth.saturating_sub(1),
                Tok::RBrace => {
                    if depth == 0 {
                        return Ok(names);
                    }
                    depth -= 1;
                    if depth == 0 && cur.len() >= 2 {
                        names.push(cur[1].clone());
                        cur.clear();
                    }
                }
                Tok::Semi if depth == 0 => {
                    if cur.len() >= 2 {
                        names.push(cur[1].clone());
                    }
                    cur.clear();
                }
                Tok::Ident(s) if depth == 0 => cur.push(s),
                _ => {}
            }
        }
    }

    /// Skips tokens up to and including the brace that closes an already opened block.
    fn skip_block(&mut self) -> Result<(), FlowError> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.bump() {
                Tok::Eof => return self.err("unterminated block"),
                Tok::LBrace => depth += 1,
                Tok::RBrace => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    // ----- steps ---------------------------------------------------------------------------

    fn steps(&mut self) -> Result<Vec<Node>, FlowError> {
        let mut out = Vec::new();
        loop {
            while self.eat(&Tok::Semi) {}
            if !self.at_step() {
                return Ok(out);
            }
            out.push(self.step()?);
        }
    }

    /// `{ properties steps }`
    fn braced(&mut self, props: &mut Props) -> Result<Vec<Node>, FlowError> {
        self.expect(Tok::LBrace, "'{'")?;
        self.props(props)?;
        let body = self.steps()?;
        self.expect(Tok::RBrace, "'}'")?;
        Ok(body)
    }

    /// `;` (empty step) or `{ properties steps }`
    fn block(&mut self, props: &mut Props) -> Result<Vec<Node>, FlowError> {
        if self.eat(&Tok::Semi) {
            Ok(Vec::new())
        } else {
            self.braced(props)
        }
    }

    fn props(&mut self, props: &mut Props) -> Result<(), FlowError> {
        while let Tok::Ident(name) = self.peek().clone() {
            if *self.peek_at(1) == Tok::Colon && PROP_NAMES.contains(&name.as_str()) {
                self.bump();
                self.bump();
                let value = self.expr()?;
                if matches!(self.peek(), Tok::Ident(u) if TIME_UNITS.contains(&u.as_str()))
                    && *self.peek_at(1) != Tok::Colon
                {
                    self.bump();
                }
                self.eat(&Tok::Semi);
                props.0.push((name, value));
            } else {
                break;
            }
        }
        Ok(())
    }

    fn step(&mut self) -> Result<Node, FlowError> {
        if self.step_depth >= MAX_STEP_DEPTH {
            return self.err(format!(
                "steps are nested more than {MAX_STEP_DEPTH} levels deep"
            ));
        }
        self.step_depth += 1;
        let result = self.step_inner();
        self.step_depth -= 1;
        result
    }

    fn step_inner(&mut self) -> Result<Node, FlowError> {
        let kw = self.ident()?;
        let mut props = Props::default();
        let step = match kw.as_str() {
            "MAP" => self.map_step(&mut props)?,
            "INVOKE" | "TRANSFORM" => Step::Invoke(self.invoke_body(&mut props)?),
            "SEQUENCE" => {
                let body = self.block(&mut props)?;
                Step::Sequence {
                    exit_on: props.take("exitOn"),
                    body,
                }
            }
            "BRANCH" => {
                let body = self.block(&mut props)?;
                Step::Branch {
                    switch: props.take("switch"),
                    eval_labels: matches!(
                        props.take("evaluateLabels"),
                        Some(Expr::Lit(Value::Bool(true)))
                    ),
                    body,
                }
            }
            "IF" => {
                self.expect(Tok::LPar, "'(' after IF")?;
                let cond = self.expr()?;
                self.expect(Tok::RPar, "')'")?;
                let then = self.braced(&mut props)?;
                let mut elseifs = Vec::new();
                while self.eat_ident("ELSEIF") {
                    self.expect(Tok::LPar, "'(' after ELSEIF")?;
                    let c = self.expr()?;
                    self.expect(Tok::RPar, "')'")?;
                    let body = self.braced(&mut Props::default())?;
                    elseifs.push((c, body));
                }
                let otherwise = if self.eat_ident("ELSE") {
                    Some(self.braced(&mut Props::default())?)
                } else {
                    None
                };
                Step::If {
                    cond,
                    then,
                    elseifs,
                    otherwise,
                }
            }
            "SWITCH" => {
                self.expect(Tok::LPar, "'(' after SWITCH")?;
                let expr = self.expr()?;
                self.expect(Tok::RPar, "')'")?;
                self.expect(Tok::LBrace, "'{'")?;
                self.props(&mut props)?;
                let mut cases = Vec::new();
                while self.eat_ident("CASE") {
                    let value = self.expr()?;
                    self.expect(Tok::Colon, "':' after CASE value")?;
                    self.props(&mut Props::default())?;
                    cases.push((value, self.steps()?));
                }
                self.expect(Tok::RBrace, "'}'")?;
                Step::Switch { expr, cases }
            }
            "LOOP" => {
                let body = self.block(&mut props)?;
                Step::Loop {
                    input: props.take("inputArray"),
                    output: props.take("outputArray"),
                    body,
                }
            }
            "REPEAT" => {
                let body = self.block(&mut props)?;
                Step::Repeat {
                    count: props.take("count"),
                    on: props.take("repeatOn"),
                    body,
                }
            }
            "WHILE" => {
                self.expect(Tok::LPar, "'(' after WHILE")?;
                let cond = self.expr()?;
                self.expect(Tok::RPar, "')'")?;
                let body = if *self.peek() == Tok::LBrace {
                    self.loop_depth += 1;
                    let body = self.braced(&mut props);
                    self.loop_depth -= 1;
                    body?
                } else {
                    Vec::new()
                };
                Step::While {
                    cond,
                    max_iter: props.take("maxIteration"),
                    body,
                }
            }
            "DO" => {
                self.loop_depth += 1;
                let body = self.braced(&mut props);
                self.loop_depth -= 1;
                let body = body?;
                self.expect_ident("UNTIL")?;
                self.expect(Tok::LPar, "'(' after UNTIL")?;
                let cond = self.expr()?;
                self.expect(Tok::RPar, "')'")?;
                if *self.peek() == Tok::LBrace {
                    self.braced(&mut Props::default())?;
                }
                self.eat(&Tok::Semi);
                Step::DoUntil {
                    cond,
                    max_iter: props.take("maxIteration"),
                    body,
                }
            }
            "TRY" => {
                let body = self.braced(&mut props)?;
                let mut catches = Vec::new();
                while self.eat_ident("CATCH") {
                    if *self.peek() == Tok::LBrace {
                        catches.push(self.braced(&mut Props::default())?);
                    } else {
                        catches.push(Vec::new());
                    }
                }
                let finally = if self.eat_ident("FINALLY") {
                    if *self.peek() == Tok::LBrace {
                        Some(self.braced(&mut Props::default())?)
                    } else {
                        Some(Vec::new())
                    }
                } else {
                    None
                };
                Step::Try {
                    body,
                    catches,
                    finally,
                }
            }
            "EXIT" => {
                if !self.eat(&Tok::Semi) {
                    self.expect(Tok::LBrace, "'{'")?;
                    self.props(&mut props)?;
                    self.expect(Tok::RBrace, "'}'")?;
                }
                Step::Exit {
                    signal: props.take("signal"),
                    exit_from: props.take("exitFrom"),
                    message: props.take("failureMessage"),
                    name: props.take("failureName"),
                }
            }
            "BREAK" | "CONTINUE" => {
                if self.loop_depth == 0 {
                    return self.err(format!(
                        "{kw} is not allowed outside of DO or WHILE loops (use EXIT {{ exitFrom: \"$parent\" }} in a LOOP)"
                    ));
                }
                if !self.eat(&Tok::Semi) && *self.peek() == Tok::LBrace {
                    self.bump();
                    self.props(&mut props)?;
                    self.expect(Tok::RBrace, "'}'")?;
                }
                if kw == "BREAK" {
                    Step::Break
                } else {
                    Step::Continue
                }
            }
            other => return self.err(format!("unknown step '{other}'")),
        };
        Ok(Node {
            label: props.lit_str("label"),
            disabled: props.lit_bool("disabled"),
            step,
        })
    }

    // ----- MAP and INVOKE ------------------------------------------------------------------

    fn map_step(&mut self, props: &mut Props) -> Result<Step, FlowError> {
        if self.eat(&Tok::Semi) {
            return Ok(Step::Map(Vec::new()));
        }
        self.expect(Tok::LBrace, "'{' after MAP")?;
        let ops = self.map_elements(props)?;
        self.expect(Tok::RBrace, "'}' to end MAP")?;
        self.eat(&Tok::Semi);
        Ok(Step::Map(ops))
    }

    /// Reads mapping elements until the closing brace (which is left unconsumed).
    fn map_elements(&mut self, props: &mut Props) -> Result<Vec<MapOp>, FlowError> {
        let mut ops = Vec::new();
        loop {
            match self.peek().clone() {
                Tok::Semi => {
                    self.bump();
                }
                Tok::Ident(s) => match s.as_str() {
                    "set" => ops.push(self.set_op()?),
                    "copy" => ops.push(self.copy_op(false)?),
                    "copy-if" => ops.push(self.copy_op(true)?),
                    "copy-if-disabled" => {
                        return self.err("'copy-if-disabled' is not supported by the WASM runtime")
                    }
                    "MAPFOREACH" => {
                        self.bump();
                        ops.push(MapOp::ForEach(Box::new(self.foreach_body()?)));
                    }
                    "drop" => {
                        self.bump();
                        let p = self.path()?;
                        self.expect(Tok::Semi, "';' after drop")?;
                        ops.push(MapOp::Drop(p));
                    }
                    "TRANSFORM" | "INVOKE" => {
                        self.bump();
                        ops.push(MapOp::Invoke(self.invoke_body(&mut Props::default())?));
                    }
                    "mapSource" | "mapTarget" => self.skip_map_decl()?,
                    name if PROP_NAMES.contains(&name) && *self.peek_at(1) == Tok::Colon => {
                        self.props(props)?
                    }
                    _ => return Ok(ops),
                },
                _ => return Ok(ops),
            }
        }
    }

    /// Everything after the `MAPFOREACH` keyword: `;` or `{ properties MAP {...} ... };`.
    fn foreach_body(&mut self) -> Result<ForEach, FlowError> {
        let mut fe = ForEach {
            in_array: None,
            out_array: None,
            mode: CopyMode::Overwrite,
            condition: None,
            body: Vec::new(),
        };
        if self.eat(&Tok::Semi) {
            return Ok(fe);
        }
        self.expect(Tok::LBrace, "'{' or ';' after MAPFOREACH")?;
        let mut props = Props::default();
        self.props(&mut props)?;
        fe.in_array = props.take("inArray");
        fe.out_array = props.take("outArray");
        fe.condition = props.take("condition");
        // `cardinality` is read and ignored.
        props.take("cardinality");
        fe.mode = match props.take("copyMode") {
            None => CopyMode::Overwrite,
            Some(Expr::Var(p)) if p.0.len() == 1 => match p.0[0].name.as_str() {
                "OVERWRITE" => CopyMode::Overwrite,
                "APPEND" => CopyMode::Append,
                "MERGE" => CopyMode::Merge,
                other => return self.err(format!("unknown copyMode '{other}'")),
            },
            Some(_) => return self.err("copyMode must be MERGE, APPEND or OVERWRITE"),
        };
        while self.eat_ident("MAP") {
            if self.eat(&Tok::Semi) {
                continue;
            }
            self.expect(Tok::LBrace, "'{' after MAP")?;
            fe.body.extend(self.map_elements(&mut Props::default())?);
            self.expect(Tok::RBrace, "'}' to end MAP")?;
            self.eat(&Tok::Semi);
        }
        self.expect(Tok::RBrace, "'}' to end MAPFOREACH")?;
        self.eat(&Tok::Semi);
        Ok(fe)
    }

    /// `mapSource { ... }`, `mapTarget[name] { ... }`: declarations only, no behaviour.
    fn skip_map_decl(&mut self) -> Result<(), FlowError> {
        self.bump();
        if self.eat(&Tok::LBrack) {
            while *self.peek() != Tok::RBrack {
                if *self.peek() == Tok::Eof {
                    return self.err("unterminated '['");
                }
                self.bump();
            }
            self.bump();
        }
        self.expect(Tok::LBrace, "'{' after mapSource/mapTarget")?;
        self.skip_block()
    }

    fn set_op(&mut self) -> Result<MapOp, FlowError> {
        self.bump(); // set
        let mut substitute = false;
        if self.eat(&Tok::LPar) {
            loop {
                let negated = self.eat(&Tok::Bang) || self.eat_ident("not");
                let attr = self.ident()?;
                if attr == "variable" {
                    substitute = !negated;
                }
                if !self.eat(&Tok::Comma) {
                    break;
                }
            }
            self.expect(Tok::RPar, "')'")?;
        }
        let target = self.path()?;
        self.expect(Tok::Assign, "'=' in set")?;
        let value = match self.peek() {
            Tok::LBrack | Tok::LBrace => SetVal::Json(self.json_value()?),
            _ => SetVal::Expr(self.expr()?),
        };
        self.expect(Tok::Semi, "';' after set")?;
        Ok(MapOp::Set {
            target,
            value,
            substitute,
        })
    }

    fn copy_op(&mut self, conditional: bool) -> Result<MapOp, FlowError> {
        self.bump(); // copy / copy-if
        let cond = if conditional {
            self.expect(Tok::LPar, "'(' after copy-if")?;
            let c = self.expr()?;
            self.expect(Tok::RPar, "')'")?;
            Some(c)
        } else {
            None
        };
        let src = self.path()?;
        self.expect(Tok::Arrow, "'->' in copy")?;
        let dst = self.path()?;
        self.expect(Tok::Semi, "';' after copy")?;
        Ok(MapOp::Copy { src, dst, cond })
    }

    /// Everything after the `INVOKE` / `TRANSFORM` keyword.
    fn invoke_body(&mut self, props: &mut Props) -> Result<Invoke, FlowError> {
        let name = self.service_ref()?;
        let mut inv = Invoke {
            name,
            input: Vec::new(),
            output: Vec::new(),
        };
        if self.eat(&Tok::Semi) {
            return Ok(inv);
        }
        self.expect(Tok::LBrace, "'{' or ';' after the service name")?;
        loop {
            match self.peek().clone() {
                Tok::RBrace => {
                    self.bump();
                    return Ok(inv);
                }
                Tok::Ident(s)
                    if (s == "input" || s == "output") && *self.peek_at(1) == Tok::LBrace =>
                {
                    self.bump();
                    self.bump();
                    let ops = self.map_elements(&mut Props::default())?;
                    self.expect(Tok::RBrace, "'}'")?;
                    self.eat(&Tok::Semi);
                    if s == "input" {
                        inv.input.extend(ops);
                    } else {
                        inv.output.extend(ops);
                    }
                }
                Tok::Ident(s) if s == "mapSource" || s == "mapTarget" => self.skip_map_decl()?,
                Tok::Ident(s)
                    if PROP_NAMES.contains(&s.as_str()) && *self.peek_at(1) == Tok::Colon =>
                {
                    self.props(props)?
                }
                other => {
                    return self.err(format!(
                        "unexpected {} inside {}",
                        describe(&other),
                        inv.name
                    ))
                }
            }
        }
    }

    // ----- JSON literals -------------------------------------------------------------------

    fn json_value(&mut self) -> Result<Value, FlowError> {
        match self.bump() {
            Tok::Str(s) => Ok(Value::String(s)),
            Tok::Int(s) | Tok::Float(s) => Ok(number(&s)),
            Tok::Minus => match self.bump() {
                Tok::Int(s) | Tok::Float(s) => Ok(number(&format!("-{s}"))),
                other => self.err(format!("expected a number, found {}", describe(&other))),
            },
            Tok::Ident(s) if s == "true" => Ok(Value::Bool(true)),
            Tok::Ident(s) if s == "false" => Ok(Value::Bool(false)),
            Tok::Ident(s) if s == "null" => Ok(Value::Null),
            Tok::LBrack => {
                let mut items = Vec::new();
                if self.eat(&Tok::RBrack) {
                    return Ok(Value::Array(items));
                }
                loop {
                    items.push(self.json_value()?);
                    if self.eat(&Tok::Comma) {
                        continue;
                    }
                    self.expect(Tok::RBrack, "']'")?;
                    return Ok(Value::Array(items));
                }
            }
            Tok::LBrace => {
                let mut map = Map::new();
                if self.eat(&Tok::RBrace) {
                    return Ok(Value::Object(map));
                }
                loop {
                    let key = match self.bump() {
                        Tok::Str(s) | Tok::Ident(s) => s,
                        other => {
                            return self.err(format!("expected a key, found {}", describe(&other)))
                        }
                    };
                    self.expect(Tok::Colon, "':'")?;
                    map.insert(key, self.json_value()?);
                    if self.eat(&Tok::Comma) {
                        continue;
                    }
                    self.expect(Tok::RBrace, "'}'")?;
                    return Ok(Value::Object(map));
                }
            }
            other => self.err(format!("expected a value, found {}", describe(&other))),
        }
    }

    // ----- paths and expressions -----------------------------------------------------------

    fn path(&mut self) -> Result<Path, FlowError> {
        let mut segs = vec![self.seg()?];
        while *self.peek() == Tok::Slash
            && matches!(self.peek_at(1), Tok::Ident(_) | Tok::Special(_))
        {
            self.bump();
            segs.push(self.seg()?);
        }
        Ok(Path(segs))
    }

    fn seg(&mut self) -> Result<Seg, FlowError> {
        let name = match self.peek().clone() {
            Tok::Ident(s) | Tok::Special(s) => {
                self.bump();
                s
            }
            other => {
                return self.err(format!(
                    "expected a variable name, found {}",
                    describe(&other)
                ))
            }
        };
        let idx = if self.eat(&Tok::LBrack) {
            let e = self.expr()?;
            self.expect(Tok::RBrack, "']'")?;
            Some(Box::new(e))
        } else {
            None
        };
        Ok(Seg { name, idx })
    }

    fn expr(&mut self) -> Result<Expr, FlowError> {
        self.binary(1)
    }

    fn bin_op(&self) -> Option<(Op, u8)> {
        Some(match self.peek() {
            Tok::OrOr => (Op::Or, 1),
            Tok::Ident(s) if s.eq_ignore_ascii_case("or") => (Op::Or, 1),
            Tok::AndAnd => (Op::And, 2),
            Tok::Ident(s) if s.eq_ignore_ascii_case("and") => (Op::And, 2),
            Tok::EqEq => (Op::Eq, 3),
            Tok::Neq => (Op::Neq, 3),
            Tok::Lt => (Op::Lt, 3),
            Tok::Gt => (Op::Gt, 3),
            Tok::Lte => (Op::Lte, 3),
            Tok::Gte => (Op::Gte, 3),
            Tok::Plus => (Op::Add, 4),
            Tok::Minus => (Op::Sub, 4),
            Tok::Star => (Op::Mul, 5),
            Tok::Slash => (Op::Div, 5),
            Tok::Pct => (Op::Rem, 5),
            _ => return None,
        })
    }

    fn binary(&mut self, min_prec: u8) -> Result<Expr, FlowError> {
        let base = self.expr_depth;
        let mut lhs = self.unary()?;
        while let Some((op, prec)) = self.bin_op() {
            if prec < min_prec {
                break;
            }
            self.bump();
            // Each link of a chain deepens the left side of the tree, so it counts as a level.
            self.expr_depth += 1;
            if self.expr_depth > MAX_EXPR_DEPTH {
                return self.expr_too_deep();
            }
            let rhs = self.binary(prec + 1)?;
            lhs = Expr::Bin(op, Box::new(lhs), Box::new(rhs));
        }
        self.expr_depth = base;
        Ok(lhs)
    }

    fn expr_too_deep<T>(&self) -> Result<T, FlowError> {
        self.err(format!(
            "expression is nested more than {MAX_EXPR_DEPTH} levels deep"
        ))
    }

    fn unary(&mut self) -> Result<Expr, FlowError> {
        if self.expr_depth >= MAX_EXPR_DEPTH {
            return self.expr_too_deep();
        }
        self.expr_depth += 1;
        let result = self.unary_inner();
        self.expr_depth -= 1;
        result
    }

    fn unary_inner(&mut self) -> Result<Expr, FlowError> {
        match self.peek() {
            Tok::Bang => {
                self.bump();
                Ok(Expr::Not(Box::new(self.unary()?)))
            }
            Tok::Minus => {
                self.bump();
                Ok(Expr::Neg(Box::new(self.unary()?)))
            }
            Tok::Ident(s) if s.eq_ignore_ascii_case("not") && *self.peek_at(1) != Tok::Colon => {
                self.bump();
                Ok(Expr::Not(Box::new(self.unary()?)))
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Result<Expr, FlowError> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.bump();
                Ok(Expr::Lit(Value::String(s)))
            }
            Tok::Int(s) | Tok::Float(s) => {
                self.bump();
                Ok(Expr::Lit(number(&s)))
            }
            Tok::Subst(name) => {
                self.bump();
                Ok(Expr::Var(Path(vec![Seg { name, idx: None }])))
            }
            Tok::LPar => {
                self.bump();
                let e = self.expr()?;
                self.expect(Tok::RPar, "')'")?;
                Ok(e)
            }
            Tok::Ident(s) if s == "true" => {
                self.bump();
                Ok(Expr::Lit(Value::Bool(true)))
            }
            Tok::Ident(s) if s == "false" => {
                self.bump();
                Ok(Expr::Lit(Value::Bool(false)))
            }
            Tok::Ident(s) if s == "null" => {
                self.bump();
                Ok(Expr::Lit(Value::Null))
            }
            Tok::Ident(_) | Tok::Special(_) => Ok(Expr::Var(self.path()?)),
            other => self.err(format!(
                "expected an expression, found {}",
                describe(&other)
            )),
        }
    }
}

fn number(text: &str) -> Value {
    if let Ok(i) = text.parse::<i64>() {
        return Value::from(i);
    }
    text.parse::<f64>()
        .ok()
        .and_then(Number::from_f64)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Str(s) => format!("string \"{s}\""),
        Tok::Int(s) | Tok::Float(s) => format!("number {s}"),
        Tok::Subst(s) => format!("'%{s}%'"),
        Tok::Special(s) => format!("'{s}'"),
        Tok::Eof => "end of file".to_string(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_service() {
        let svc = parse(
            "interface t\nservice s (input { String a; } output { String b; recordList r { String x; }; }) { MAP { copy a -> b; } }",
        )
        .unwrap();
        assert_eq!(svc.name, "s");
        assert_eq!(svc.outputs, vec!["b".to_string(), "r".to_string()]);
        assert_eq!(svc.body.len(), 1);
    }

    #[test]
    fn parses_service_without_interface_or_signature() {
        let svc = parse("service s { MAP; }").unwrap();
        assert!(svc.outputs.is_empty());
    }

    #[test]
    fn rejects_unbalanced_braces() {
        let err = parse("service s { MAP { set a = \"1\"; }").unwrap_err();
        assert_eq!(err.name, "ParseError");
    }

    #[test]
    fn parses_mapforeach_and_still_rejects_copy_if_disabled() {
        let src =
            "service s { MAP { MAPFOREACH { copyMode: MERGE; inArray: \"a\"; outArray: \"b\"; \
                   condition: x > 1; cardinality: 2; MAP { copy n -> m; } MAP { drop z; } }; } }";
        let svc = parse(src).unwrap();
        let Step::Map(ops) = &svc.body[0].step else {
            panic!("expected MAP")
        };
        let MapOp::ForEach(fe) = &ops[0] else {
            panic!("expected MAPFOREACH")
        };
        assert_eq!(fe.mode, CopyMode::Merge);
        assert!(fe.in_array.is_some() && fe.out_array.is_some() && fe.condition.is_some());
        assert_eq!(fe.body.len(), 2);
        assert!(parse("service s { MAP { MAPFOREACH; } }").is_ok());
        assert!(parse("service s { MAP { MAPFOREACH { copyMode: SIDEWAYS; } ; } }").is_err());
        assert!(parse("service s { MAP { copy-if-disabled (a) b -> c; } }").is_err());
    }

    #[test]
    fn break_and_continue_need_a_do_or_while() {
        for kw in ["BREAK", "CONTINUE"] {
            let ok_while = format!("service s {{ WHILE (true) {{ {kw} }} }}");
            let ok_do = format!("service s {{ DO {{ {kw}; }} UNTIL (true) }}");
            // A LOOP nested in a WHILE is fine: the transpiler counts only DO and WHILE.
            let ok_nested =
                format!("service s {{ WHILE (true) {{ LOOP {{ inputArray: \"a\"; {kw} }} }} }}");
            assert!(parse(&ok_while).is_ok(), "{kw} in WHILE");
            assert!(parse(&ok_do).is_ok(), "{kw} in DO");
            assert!(parse(&ok_nested).is_ok(), "{kw} in LOOP inside WHILE");
            for outer in [
                "LOOP { inputArray: \"a\";",
                "REPEAT { count: 2;",
                "SEQUENCE {",
            ] {
                let src = format!("service s {{ {outer} {kw} }} }}");
                let err = parse(&src).unwrap_err();
                assert_eq!(err.name, "ParseError", "{src}");
                assert!(err.message.contains("DO or WHILE"), "{}", err.message);
            }
            assert!(parse(&format!("service s {{ {kw} }}")).is_err());
            // The depth is restored after the loop ends.
            let after = format!("service s {{ WHILE (true) {{ MAP; }} {kw} }}");
            assert!(parse(&after).is_err());
        }
    }

    #[test]
    fn parses_expression_precedence() {
        let e = parse_expression("a > 1 && b < 2 || c == 3").unwrap();
        assert!(matches!(e, Expr::Bin(Op::Or, _, _)));
    }
}
