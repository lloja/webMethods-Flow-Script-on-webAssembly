use serde_json::Value;

/// A parsed flow service.
#[derive(Debug, Clone)]
pub struct Service {
    pub name: String,
    /// Names of the top level fields declared in the `input { }` signature.
    pub inputs: Vec<String>,
    /// Names of the top level fields declared in the `output { }` signature. When empty, the
    /// whole pipeline is returned.
    pub outputs: Vec<String>,
    pub body: Vec<Node>,
}

/// A step plus the properties every step can carry.
#[derive(Debug, Clone)]
pub struct Node {
    pub label: Option<String>,
    pub disabled: bool,
    pub step: Step,
}

#[derive(Debug, Clone)]
pub enum Step {
    Map(Vec<MapOp>),
    Invoke(Invoke),
    Sequence {
        exit_on: Option<Expr>,
        body: Vec<Node>,
    },
    Branch {
        switch: Option<Expr>,
        eval_labels: bool,
        body: Vec<Node>,
    },
    If {
        cond: Expr,
        then: Vec<Node>,
        elseifs: Vec<(Expr, Vec<Node>)>,
        otherwise: Option<Vec<Node>>,
    },
    Switch {
        expr: Expr,
        cases: Vec<(Expr, Vec<Node>)>,
    },
    Loop {
        input: Option<Expr>,
        output: Option<Expr>,
        body: Vec<Node>,
    },
    Repeat {
        count: Option<Expr>,
        on: Option<Expr>,
        body: Vec<Node>,
    },
    While {
        cond: Expr,
        max_iter: Option<Expr>,
        body: Vec<Node>,
    },
    DoUntil {
        cond: Expr,
        max_iter: Option<Expr>,
        body: Vec<Node>,
    },
    Try {
        body: Vec<Node>,
        catches: Vec<Vec<Node>>,
        finally: Option<Vec<Node>>,
    },
    Exit {
        signal: Option<Expr>,
        exit_from: Option<Expr>,
        message: Option<Expr>,
        name: Option<Expr>,
    },
    Break,
    Continue,
}

/// `INVOKE` and `TRANSFORM` share one representation.
#[derive(Debug, Clone)]
pub struct Invoke {
    pub name: String,
    pub input: Vec<MapOp>,
    pub output: Vec<MapOp>,
}

#[derive(Debug, Clone)]
pub enum MapOp {
    Set {
        target: Path,
        value: SetVal,
        /// `set (variable)`: replace `%name%` tokens in a string value.
        substitute: bool,
    },
    Copy {
        src: Path,
        dst: Path,
        cond: Option<Expr>,
    },
    Drop(Path),
    Invoke(Invoke),
    ForEach(Box<ForEach>),
}

/// `MAPFOREACH`: maps each element of `inArray` to an element of `outArray`. Paths in the
/// body are relative to the input element (sources) and the output element (targets).
#[derive(Debug, Clone)]
pub struct ForEach {
    pub in_array: Option<Expr>,
    /// Defaults to `in_array`.
    pub out_array: Option<Expr>,
    pub mode: CopyMode,
    /// Elements for which this is false are left out of the output.
    pub condition: Option<Expr>,
    pub body: Vec<MapOp>,
}

/// How `MAPFOREACH` combines its result with what `outArray` already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyMode {
    /// Replace the array.
    Overwrite,
    /// Add the new elements after the existing ones.
    Append,
    /// Map onto the existing element at the same index, keeping fields the body does not touch.
    Merge,
}

#[derive(Debug, Clone)]
pub enum SetVal {
    Json(Value),
    Expr(Expr),
}

#[derive(Debug, Clone)]
pub struct Path(pub Vec<Seg>);

#[derive(Debug, Clone)]
pub struct Seg {
    pub name: String,
    pub idx: Option<Box<Expr>>,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Lit(Value),
    Var(Path),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    Eq,
    Neq,
    Lt,
    Gt,
    Lte,
    Gte,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}
