//! Tree-walking interpreter for the parsed flow.
//!
//! `LOOP` with `outputArray`: inside the body the output array's name holds one element (the
//! body sets it), and after each iteration that value is collected into the array.

use std::cmp::Ordering;

use serde_json::{Map, Value};

use crate::ast::*;
use crate::error::FlowError;
use crate::parser::parse_expression;
use crate::pipeline::{get_at, path_from_str, remove_at, set_at, substitute, Segs};
use crate::services;
use crate::value::{as_number, compare, num_value, to_text, truthy};

/// Maximum number of steps and loop iterations in one run.
pub const STEP_LIMIT: u64 = 5_000_000;

/// Maximum number of entries kept in a trace; later steps are not recorded.
pub const TRACE_LIMIT: usize = 10_000;

/// System variables: the 0-based iteration of `LOOP`, `WHILE` and `DO`, and the retry number of `REPEAT`.
const ITERATION: &str = "$iterationCount";
const RETRIES: &str = "$retries";
pub(crate) const SYSTEM_VARS: [&str; 2] = [ITERATION, RETRIES];

#[derive(Debug, Clone)]
pub struct RunResult {
    /// The pipeline, restricted to the outputs declared in the service signature.
    pub output: Value,
    /// Messages written by `pub.flow:debugLog`.
    pub logs: Vec<String>,
    /// The HTTP response the `pub.flow:setHTTPResponse` family set, for the host to send; see
    /// [`crate::httpresp::take`]. `None` when none of them ran.
    pub response: Option<Value>,
    /// One entry per executed step, in the order the steps finished (a block comes after the
    /// steps inside it). Empty unless the run was started with tracing on.
    pub trace: Vec<TraceEntry>,
    /// `true` when more than [`TRACE_LIMIT`] steps ran and the rest were not recorded.
    pub trace_truncated: bool,
}

/// The state of the pipeline after one step.
#[derive(Debug, Clone)]
pub struct TraceEntry {
    /// The step kind, such as `MAP`, `IF` or `INVOKE pub.math:addInts`.
    pub step: String,
    /// The step label, when it has one.
    pub label: Option<String>,
    /// Nesting depth; top-level steps are 1.
    pub depth: usize,
    /// A copy of the whole pipeline when the step finished.
    pub pipeline: Value,
    /// The failure message when the step failed (a failure that a `TRY` then caught).
    pub error: Option<String>,
}

/// How a step finished, when it did not fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctl {
    Normal,
    Break,
    Continue,
    ExitFlow,
    ExitParent,
}

pub fn run(svc: &Service, input: Value) -> Result<RunResult, FlowError> {
    run_with(svc, input, false)
}

/// Like [`run`]; with `trace` on, the result also holds the pipeline after every step.
pub fn run_with(svc: &Service, input: Value, trace: bool) -> Result<RunResult, FlowError> {
    let pipe = match input {
        Value::Object(_) => input,
        Value::Null => Value::Object(Map::new()),
        _ => return Err(FlowError::flow("the input must be a JSON object")),
    };
    crate::jsoniter::reset();
    crate::iostreams::reset_all();
    crate::mime::reset();
    crate::storage::reset_all();
    crate::synchronization::reset_all();
    crate::flowsvc::reset();
    crate::httpresp::reset();
    crate::cache::start_run();
    let mut rt = Runtime {
        pipe,
        last_error: None,
        logs: Vec::new(),
        fuel: STEP_LIMIT,
        tracing: trace,
        trace: Vec::new(),
        trace_truncated: false,
        depth: 0,
    };
    rt.exec_nodes(&svc.body)?;
    let output = if svc.outputs.is_empty() {
        rt.pipe
    } else {
        let mut o = Map::new();
        for name in &svc.outputs {
            if let Some(v) = rt.pipe.get(name) {
                o.insert(name.clone(), v.clone());
            }
        }
        Value::Object(o)
    };
    Ok(RunResult {
        output,
        logs: rt.logs,
        response: crate::httpresp::take(),
        trace: rt.trace,
        trace_truncated: rt.trace_truncated,
    })
}

struct Runtime {
    pipe: Value,
    last_error: Option<FlowError>,
    logs: Vec<String>,
    fuel: u64,
    tracing: bool,
    trace: Vec<TraceEntry>,
    trace_truncated: bool,
    depth: usize,
}

impl Runtime {
    fn tick(&mut self) -> Result<(), FlowError> {
        if self.fuel == 0 {
            return Err(FlowError::new(
                "StepLimitExceeded",
                format!("step limit of {STEP_LIMIT} exceeded"),
            ));
        }
        self.fuel -= 1;
        Ok(())
    }

    // ----- steps ---------------------------------------------------------------------------

    fn exec_nodes(&mut self, nodes: &[Node]) -> Result<Ctl, FlowError> {
        for node in nodes {
            if node.disabled {
                continue;
            }
            let ctl = self.exec_node(node)?;
            if ctl != Ctl::Normal {
                return Ok(ctl);
            }
        }
        Ok(Ctl::Normal)
    }

    /// Runs steps as the body of a block, which is where `EXIT` from `$parent` stops.
    fn exec_block(&mut self, nodes: &[Node]) -> Result<Ctl, FlowError> {
        Ok(match self.exec_nodes(nodes)? {
            Ctl::ExitParent => Ctl::Normal,
            other => other,
        })
    }

    /// Runs one step; with tracing on, records the pipeline once the step has finished.
    fn exec_node(&mut self, node: &Node) -> Result<Ctl, FlowError> {
        if !self.tracing {
            return self.exec_step(node);
        }
        self.depth += 1;
        let result = self.exec_step(node);
        self.depth -= 1;
        if self.trace.len() >= TRACE_LIMIT {
            self.trace_truncated = true;
        } else {
            self.trace.push(TraceEntry {
                step: step_name(&node.step),
                label: node.label.clone(),
                depth: self.depth + 1,
                pipeline: self.pipe.clone(),
                error: result.as_ref().err().map(|e| e.to_string()),
            });
        }
        result
    }

    fn exec_step(&mut self, node: &Node) -> Result<Ctl, FlowError> {
        self.tick()?;
        match &node.step {
            Step::Map(ops) => {
                self.apply_ops(ops)?;
                Ok(Ctl::Normal)
            }
            Step::Invoke(inv) => {
                self.invoke(inv)?;
                Ok(Ctl::Normal)
            }
            Step::Sequence { exit_on, body } => self.sequence(exit_on.as_ref(), body),
            Step::Branch {
                switch,
                eval_labels,
                body,
            } => self.branch(switch.as_ref(), *eval_labels, body),
            Step::If {
                cond,
                then,
                elseifs,
                otherwise,
            } => {
                if truthy(&self.eval(cond)?) {
                    return self.exec_block(then);
                }
                for (c, body) in elseifs {
                    if truthy(&self.eval(c)?) {
                        return self.exec_block(body);
                    }
                }
                match otherwise {
                    Some(body) => self.exec_block(body),
                    None => Ok(Ctl::Normal),
                }
            }
            Step::Switch { expr, cases } => self.switch(expr, cases),
            Step::Loop {
                input,
                output,
                body,
            } => self.loop_step(input.as_ref(), output.as_ref(), body),
            Step::Repeat { count, on, body } => self.repeat(count.as_ref(), on.as_ref(), body),
            Step::While {
                cond,
                max_iter,
                body,
            } => {
                let saved = self.sys_save(ITERATION);
                let r = self.while_step(cond, max_iter.as_ref(), body);
                self.sys_restore(ITERATION, saved);
                r
            }
            Step::DoUntil {
                cond,
                max_iter,
                body,
            } => {
                let saved = self.sys_save(ITERATION);
                let r = self.do_step(cond, max_iter.as_ref(), body);
                self.sys_restore(ITERATION, saved);
                r
            }
            Step::Try {
                body,
                catches,
                finally,
            } => self.try_step(body, catches, finally.as_deref()),
            Step::Exit {
                signal,
                exit_from,
                message,
                name,
            } => {
                let signal = signal
                    .as_ref()
                    .and_then(word)
                    .unwrap_or_else(|| "SUCCESS".into());
                if signal.eq_ignore_ascii_case("FAILURE") {
                    let msg = match message {
                        Some(e) => to_text(&self.eval(e)?),
                        None => "Exit with failure".to_string(),
                    };
                    let nm = match name {
                        Some(e) => to_text(&self.eval(e)?),
                        None => "FlowException".to_string(),
                    };
                    return Err(FlowError::new(&nm, msg));
                }
                Ok(match exit_from.as_ref().and_then(word).as_deref() {
                    Some("$flow") => Ctl::ExitFlow,
                    Some("$loop") => Ctl::Break,
                    Some("$iteration") => Ctl::Continue,
                    _ => Ctl::ExitParent,
                })
            }
            Step::Break => Ok(Ctl::Break),
            Step::Continue => Ok(Ctl::Continue),
        }
    }

    fn sequence(&mut self, exit_on: Option<&Expr>, body: &[Node]) -> Result<Ctl, FlowError> {
        let mode = exit_on
            .and_then(word)
            .unwrap_or_else(|| "FAILURE".into())
            .to_ascii_uppercase();
        if mode != "SUCCESS" && mode != "DONE" {
            return self.exec_block(body);
        }
        // exitOn SUCCESS / DONE: failures of the children are swallowed.
        let mut last_failure = None;
        for node in body.iter().filter(|n| !n.disabled) {
            match self.exec_node(node) {
                Ok(Ctl::ExitParent) => return Ok(Ctl::Normal),
                Ok(Ctl::Normal) => return Ok(Ctl::Normal),
                Ok(other) => return Ok(other),
                Err(e) if e.name == "StepLimitExceeded" => return Err(e),
                Err(e) => {
                    self.last_error = Some(e.clone());
                    if mode == "DONE" {
                        return Ok(Ctl::Normal);
                    }
                    last_failure = Some(e);
                }
            }
        }
        match last_failure {
            Some(e) => Err(e),
            None => Ok(Ctl::Normal),
        }
    }

    fn branch(
        &mut self,
        switch: Option<&Expr>,
        eval_labels: bool,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let children: Vec<&Node> = body.iter().filter(|n| !n.disabled).collect();
        let by_label = |label: &str| {
            children
                .iter()
                .find(|n| n.label.as_deref() == Some(label))
                .copied()
        };

        let chosen: Option<&Node> = if eval_labels {
            let mut hit = None;
            for node in &children {
                let Some(label) = node.label.as_deref() else {
                    continue;
                };
                if label == "$default" {
                    continue;
                }
                let expr = parse_expression(label)?;
                if truthy(&self.eval(&expr)?) {
                    hit = Some(*node);
                    break;
                }
            }
            hit.or_else(|| by_label("$default"))
        } else {
            let value = match switch {
                Some(Expr::Lit(Value::String(s))) => get_at(&self.pipe, &path_from_str(s))
                    .cloned()
                    .unwrap_or(Value::Null),
                Some(e) => self.eval(e)?,
                None => Value::Null,
            };
            let hit = if value.is_null() {
                by_label("$null")
            } else {
                by_label(&to_text(&value))
            };
            hit.or_else(|| by_label("$default"))
        };

        match chosen {
            Some(node) => Ok(match self.exec_node(node)? {
                Ctl::ExitParent => Ctl::Normal,
                other => other,
            }),
            None => Ok(Ctl::Normal),
        }
    }

    fn switch(&mut self, expr: &Expr, cases: &[(Expr, Vec<Node>)]) -> Result<Ctl, FlowError> {
        let value = self.eval(expr)?;
        let mut default = None;
        for (label, body) in cases {
            let text = case_label(label);
            match text.as_deref() {
                Some("$default") => default = default.or(Some(body)),
                Some("$null") if value.is_null() => return self.exec_block(body),
                Some("$null") => {}
                _ => {
                    let lv = self.eval(label)?;
                    if !value.is_null() && compare(&value, &lv) == Some(Ordering::Equal) {
                        return self.exec_block(body);
                    }
                }
            }
        }
        match default {
            Some(body) => self.exec_block(body),
            None => Ok(Ctl::Normal),
        }
    }

    fn while_step(
        &mut self,
        cond: &Expr,
        max_iter: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let max = self.max_iter(max_iter)?;
        let mut n = 0u64;
        while max.is_none_or(|m| n < m) && truthy(&self.eval(cond)?) {
            self.tick()?;
            self.sys_set(ITERATION, n);
            n += 1;
            match self.exec_nodes(body)? {
                Ctl::Break | Ctl::ExitParent => break,
                Ctl::ExitFlow => return Ok(Ctl::ExitFlow),
                Ctl::Continue | Ctl::Normal => {}
            }
        }
        Ok(Ctl::Normal)
    }

    fn do_step(
        &mut self,
        cond: &Expr,
        max_iter: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let max = self.max_iter(max_iter)?;
        let mut n = 0u64;
        loop {
            self.tick()?;
            self.sys_set(ITERATION, n);
            n += 1;
            match self.exec_nodes(body)? {
                Ctl::Break | Ctl::ExitParent => break,
                Ctl::ExitFlow => return Ok(Ctl::ExitFlow),
                Ctl::Continue | Ctl::Normal => {}
            }
            if max.is_some_and(|m| n >= m) || truthy(&self.eval(cond)?) {
                break;
            }
        }
        Ok(Ctl::Normal)
    }

    /// Sets a system variable such as `$iterationCount`.
    fn sys_set(&mut self, name: &str, n: u64) {
        if let Some(o) = self.pipe.as_object_mut() {
            o.insert(name.to_string(), Value::String(n.to_string()));
        }
    }

    fn sys_save(&self, name: &str) -> Option<Value> {
        self.pipe.get(name).cloned()
    }

    /// Puts a system variable back to what an enclosing loop had set, or removes it.
    fn sys_restore(&mut self, name: &str, saved: Option<Value>) {
        if let Some(o) = self.pipe.as_object_mut() {
            match saved {
                Some(v) => {
                    o.insert(name.to_string(), v);
                }
                None => {
                    o.shift_remove(name);
                }
            }
        }
    }

    fn loop_step(
        &mut self,
        input: Option<&Expr>,
        output: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let saved = self.sys_save(ITERATION);
        let r = self.loop_inner(input, output, body);
        self.sys_restore(ITERATION, saved);
        r
    }

    fn loop_inner(
        &mut self,
        input: Option<&Expr>,
        output: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let Some(input) = input else {
            return Err(FlowError::flow("LOOP needs an inputArray"));
        };
        let in_path = self.path_of(input)?;
        let out_path = match output {
            Some(e) => Some(self.path_of(e)?),
            None => None,
        };
        let original = get_at(&self.pipe, &in_path).cloned().unwrap_or(Value::Null);
        let items = match &original {
            Value::Array(a) => a.clone(),
            _ => Vec::new(),
        };

        let mut collected = Vec::new();
        let mut result = Ok(Ctl::Normal);
        for (i, item) in items.into_iter().enumerate() {
            let step: Result<Ctl, FlowError> = (|| {
                self.tick()?;
                set_at(&mut self.pipe, &in_path, item)?;
                self.sys_set(ITERATION, i as u64);
                let ctl = self.exec_nodes(body)?;
                if let Some(out) = &out_path {
                    collected.push(get_at(&self.pipe, out).cloned().unwrap_or(Value::Null));
                }
                Ok(ctl)
            })();
            match step {
                Ok(Ctl::Break) | Ok(Ctl::ExitParent) => break,
                Ok(Ctl::ExitFlow) => {
                    result = Ok(Ctl::ExitFlow);
                    break;
                }
                Ok(Ctl::Continue) | Ok(Ctl::Normal) => {}
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }

        set_at(&mut self.pipe, &in_path, original)?;
        if let (Some(path), Ok(_)) = (&out_path, &result) {
            set_at(&mut self.pipe, path, Value::Array(collected))?;
        }
        result
    }

    fn repeat(
        &mut self,
        count: Option<&Expr>,
        on: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let saved = self.sys_save(RETRIES);
        let r = self.repeat_inner(count, on, body);
        self.sys_restore(RETRIES, saved);
        r
    }

    fn repeat_inner(
        &mut self,
        count: Option<&Expr>,
        on: Option<&Expr>,
        body: &[Node],
    ) -> Result<Ctl, FlowError> {
        let count = match count {
            Some(e) => as_number(&self.eval(e)?).unwrap_or(0.0).max(0.0) as u64,
            None => 0,
        };
        let on_success = on
            .and_then(word)
            .is_some_and(|w| w.eq_ignore_ascii_case("SUCCESS"));

        if on_success {
            for i in 0..count.max(1) {
                self.tick()?;
                self.sys_set(RETRIES, i);
                match self.exec_nodes(body)? {
                    Ctl::Break | Ctl::ExitParent => break,
                    Ctl::ExitFlow => return Ok(Ctl::ExitFlow),
                    Ctl::Continue | Ctl::Normal => {}
                }
            }
            return Ok(Ctl::Normal);
        }

        let mut retries = 0u64;
        loop {
            self.tick()?;
            self.sys_set(RETRIES, retries);
            match self.exec_nodes(body) {
                Ok(Ctl::ExitFlow) => return Ok(Ctl::ExitFlow),
                Ok(_) => return Ok(Ctl::Normal),
                Err(e) if e.name != "StepLimitExceeded" && retries < count => {
                    retries += 1;
                    self.last_error = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn try_step(
        &mut self,
        body: &[Node],
        catches: &[Vec<Node>],
        finally: Option<&[Node]>,
    ) -> Result<Ctl, FlowError> {
        let mut result = self.exec_block(body);
        if let Err(e) = &result {
            if e.name == "StepLimitExceeded" {
                return result;
            }
            if let Some(catch) = catches.first() {
                self.last_error = Some(e.clone());
                result = self.exec_block(catch);
            }
        }
        if let Some(f) = finally {
            if let Err(e) = &result {
                if e.name == "StepLimitExceeded" {
                    return result;
                }
            }
            self.exec_block(f)?;
        }
        result
    }

    /// `maxIteration`: a negative number (the Designer writes `-1`) means no limit.
    fn max_iter(&mut self, e: Option<&Expr>) -> Result<Option<u64>, FlowError> {
        Ok(match e {
            Some(e) => as_number(&self.eval(e)?)
                .filter(|n| *n >= 0.0)
                .map(|n| n as u64),
            None => None,
        })
    }

    // ----- INVOKE and MAP ------------------------------------------------------------------

    fn invoke(&mut self, inv: &Invoke) -> Result<(), FlowError> {
        self.apply_ops(&inv.input)?;
        match services::call(
            &inv.name,
            &mut self.pipe,
            self.last_error.as_ref(),
            &mut self.logs,
        ) {
            Some(result) => result?,
            None => {
                return Err(FlowError::flow(format!(
                    "service {} is not supported by the WASM runtime",
                    inv.name
                )))
            }
        }
        self.apply_ops(&inv.output)
    }

    fn apply_ops(&mut self, ops: &[MapOp]) -> Result<(), FlowError> {
        for op in ops {
            self.tick()?;
            match op {
                MapOp::Set {
                    target,
                    value,
                    substitute: subst,
                } => {
                    let segs = self.resolve(target)?;
                    let mut v = match value {
                        SetVal::Json(v) => v.clone(),
                        SetVal::Expr(e) => self.eval(e)?,
                    };
                    if *subst {
                        if let Value::String(s) = &v {
                            v = Value::String(substitute(s, &self.pipe));
                        }
                    }
                    set_at(&mut self.pipe, &segs, v)?;
                }
                MapOp::Copy { src, dst, cond } => {
                    if let Some(c) = cond {
                        if !truthy(&self.eval(c)?) {
                            continue;
                        }
                    }
                    let from = self.resolve(src)?;
                    let to = self.resolve(dst)?;
                    if let Some(v) = get_at(&self.pipe, &from).cloned() {
                        set_at(&mut self.pipe, &to, v)?;
                    }
                }
                MapOp::Drop(p) => {
                    let segs = self.resolve(p)?;
                    remove_at(&mut self.pipe, &segs);
                }
                MapOp::Invoke(inv) => self.invoke(inv)?,
                MapOp::ForEach(fe) => self.foreach_op(fe, None)?,
            }
        }
        Ok(())
    }

    /// `MAPFOREACH`. Reads `inArray` from the pipeline (or, nested, from the current input
    /// element) and writes `outArray` to `dest`, which is the pipeline when `None`.
    fn foreach_op(&mut self, fe: &ForEach, dest: Option<&mut Value>) -> Result<(), FlowError> {
        let in_expr = fe
            .in_array
            .as_ref()
            .ok_or_else(|| FlowError::flow("MAPFOREACH needs an inArray"))?;
        let in_segs = self.path_of(in_expr)?;
        let out_segs = match &fe.out_array {
            Some(e) => self.path_of(e)?,
            None => in_segs.clone(),
        };
        let existing = match dest.as_deref() {
            Some(d) => array_at(d, &out_segs),
            None => array_at(&self.pipe, &out_segs),
        };
        let input = match get_at(&self.pipe, &in_segs) {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::Null) | None => Vec::new(),
            Some(_) => return Err(FlowError::flow("MAPFOREACH inArray is not an array")),
        };

        let mut items = Vec::with_capacity(input.len());
        for (i, element) in input.into_iter().enumerate() {
            let start = match existing.get(i) {
                Some(old) if fe.mode == CopyMode::Merge && old.is_object() => old.clone(),
                _ => Value::Object(Map::new()),
            };
            // Inside the body the pipeline is the input element; it is restored on every exit.
            let outer = std::mem::replace(&mut self.pipe, element);
            let item = self.foreach_element(fe, start);
            self.pipe = outer;
            if let Some(item) = item? {
                items.push(item);
            }
        }

        let result = match fe.mode {
            CopyMode::Overwrite => items,
            CopyMode::Append => existing.into_iter().chain(items).collect(),
            CopyMode::Merge => {
                let mut merged = existing;
                for (i, item) in items.into_iter().enumerate() {
                    if i < merged.len() {
                        merged[i] = item;
                    } else {
                        merged.push(item);
                    }
                }
                merged
            }
        };
        match dest {
            Some(d) => set_at(d, &out_segs, Value::Array(result)),
            None => set_at(&mut self.pipe, &out_segs, Value::Array(result)),
        }
    }

    /// One `MAPFOREACH` element, with `self.pipe` set to the input element. `None` when the
    /// condition is false.
    fn foreach_element(
        &mut self,
        fe: &ForEach,
        mut item: Value,
    ) -> Result<Option<Value>, FlowError> {
        self.tick()?;
        if let Some(c) = &fe.condition {
            if !truthy(&self.eval(c)?) {
                return Ok(None);
            }
        }
        self.scoped_ops(&fe.body, &mut item)?;
        Ok(Some(item))
    }

    /// Like [`Self::apply_ops`], but sources are read from the pipeline and targets are written
    /// to `target`.
    fn scoped_ops(&mut self, ops: &[MapOp], target: &mut Value) -> Result<(), FlowError> {
        for op in ops {
            self.tick()?;
            match op {
                MapOp::Set {
                    target: path,
                    value,
                    substitute: subst,
                } => {
                    let segs = self.resolve(path)?;
                    let mut v = match value {
                        SetVal::Json(v) => v.clone(),
                        SetVal::Expr(e) => self.eval(e)?,
                    };
                    if *subst {
                        if let Value::String(s) = &v {
                            v = Value::String(substitute(s, &self.pipe));
                        }
                    }
                    set_at(target, &segs, v)?;
                }
                MapOp::Copy { src, dst, cond } => {
                    if let Some(c) = cond {
                        if !truthy(&self.eval(c)?) {
                            continue;
                        }
                    }
                    let from = self.resolve(src)?;
                    let to = self.resolve(dst)?;
                    if let Some(v) = get_at(&self.pipe, &from).cloned() {
                        set_at(target, &to, v)?;
                    }
                }
                MapOp::Drop(p) => {
                    let segs = self.resolve(p)?;
                    remove_at(target, &segs);
                }
                MapOp::Invoke(_) => {
                    return Err(FlowError::flow(
                        "INVOKE and TRANSFORM are not supported inside MAPFOREACH",
                    ))
                }
                MapOp::ForEach(fe) => self.foreach_op(fe, Some(&mut *target))?,
            }
        }
        Ok(())
    }

    // ----- expressions ---------------------------------------------------------------------

    fn resolve(&mut self, p: &Path) -> Result<Segs, FlowError> {
        let mut out = Vec::with_capacity(p.0.len());
        for seg in &p.0 {
            let idx = match &seg.idx {
                Some(e) => {
                    let v = self.eval(e)?;
                    match as_number(&v) {
                        Some(n) if n >= 0.0 && n.fract() == 0.0 => Some(n as usize),
                        _ => {
                            return Err(FlowError::flow(format!(
                                "invalid index '{}' for {}",
                                to_text(&v),
                                seg.name
                            )))
                        }
                    }
                }
                None => None,
            };
            out.push((seg.name.clone(), idx));
        }
        Ok(out)
    }

    /// For `LOOP` properties: a string literal or a variable, read as a pipeline path.
    fn path_of(&mut self, e: &Expr) -> Result<Segs, FlowError> {
        match e {
            Expr::Lit(Value::String(s)) => Ok(path_from_str(s)),
            Expr::Var(p) => self.resolve(p),
            _ => Err(FlowError::flow("expected a pipeline path")),
        }
    }

    fn eval(&mut self, e: &Expr) -> Result<Value, FlowError> {
        match e {
            Expr::Lit(v) => Ok(v.clone()),
            Expr::Var(p) => {
                let segs = self.resolve(p)?;
                Ok(get_at(&self.pipe, &segs).cloned().unwrap_or(Value::Null))
            }
            Expr::Not(inner) => Ok(Value::Bool(!truthy(&self.eval(inner)?))),
            Expr::Neg(inner) => {
                let v = self.eval(inner)?;
                match as_number(&v) {
                    Some(n) => Ok(num_value(-n)),
                    None => Err(FlowError::flow(format!("cannot negate '{}'", to_text(&v)))),
                }
            }
            Expr::Bin(Op::Or, l, r) => {
                let v = truthy(&self.eval(l)?) || truthy(&self.eval(r)?);
                Ok(Value::Bool(v))
            }
            Expr::Bin(Op::And, l, r) => {
                let v = truthy(&self.eval(l)?) && truthy(&self.eval(r)?);
                Ok(Value::Bool(v))
            }
            Expr::Bin(op, l, r) => {
                let (a, b) = (self.eval(l)?, self.eval(r)?);
                binary(*op, &a, &b)
            }
        }
    }
}

/// The array at `segs`, or an empty one when the path is missing or not an array.
fn array_at(root: &Value, segs: &Segs) -> Vec<Value> {
    match get_at(root, segs) {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn binary(op: Op, a: &Value, b: &Value) -> Result<Value, FlowError> {
    let ord = compare(a, b);
    let result = match op {
        Op::Eq => ord == Some(Ordering::Equal),
        Op::Neq => ord != Some(Ordering::Equal),
        Op::Lt => ord == Some(Ordering::Less),
        Op::Gt => ord == Some(Ordering::Greater),
        Op::Lte => matches!(ord, Some(Ordering::Less | Ordering::Equal)),
        Op::Gte => matches!(ord, Some(Ordering::Greater | Ordering::Equal)),
        _ => return arithmetic(op, a, b),
    };
    Ok(Value::Bool(result))
}

fn arithmetic(op: Op, a: &Value, b: &Value) -> Result<Value, FlowError> {
    let (x, y) = (as_number(a), as_number(b));
    if op == Op::Add && (x.is_none() || y.is_none()) {
        return Ok(Value::String(format!("{}{}", to_text(a), to_text(b))));
    }
    let (Some(x), Some(y)) = (x, y) else {
        return Err(FlowError::flow(format!(
            "arithmetic needs numbers, got '{}' and '{}'",
            to_text(a),
            to_text(b)
        )));
    };
    let r = match op {
        Op::Add => x + y,
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::Div | Op::Rem if y == 0.0 => return Err(FlowError::flow("/ by zero")),
        Op::Div => x / y,
        Op::Rem => x % y,
        _ => unreachable!("comparison and logic operators are handled before"),
    };
    Ok(num_value(r))
}

/// The step kind for a trace entry.
fn step_name(step: &Step) -> String {
    match step {
        Step::Map(_) => "MAP".into(),
        Step::Invoke(inv) => format!("INVOKE {}", inv.name),
        Step::Sequence { .. } => "SEQUENCE".into(),
        Step::Branch { .. } => "BRANCH".into(),
        Step::If { .. } => "IF".into(),
        Step::Switch { .. } => "SWITCH".into(),
        Step::Loop { .. } => "LOOP".into(),
        Step::Repeat { .. } => "REPEAT".into(),
        Step::While { .. } => "WHILE".into(),
        Step::DoUntil { .. } => "DO".into(),
        Step::Try { .. } => "TRY".into(),
        Step::Exit { .. } => "EXIT".into(),
        Step::Break => "BREAK".into(),
        Step::Continue => "CONTINUE".into(),
    }
}

/// A bare word (`FAILURE`, `$flow`) or a string literal, read as text rather than as a variable.
fn word(e: &Expr) -> Option<String> {
    match e {
        Expr::Lit(Value::String(s)) => Some(s.clone()),
        Expr::Var(Path(segs)) if segs.len() == 1 && segs[0].idx.is_none() => {
            Some(segs[0].name.clone())
        }
        _ => None,
    }
}

/// The label of a `CASE`, when it is a plain value or one of `$default` / `$null`.
fn case_label(e: &Expr) -> Option<String> {
    match e {
        Expr::Lit(Value::String(s)) if s == "$default" || s == "$null" => Some(s.clone()),
        Expr::Var(Path(segs)) if segs.len() == 1 && segs[0].name.starts_with('$') => {
            Some(segs[0].name.clone())
        }
        _ => None,
    }
}
