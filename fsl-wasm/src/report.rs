//! `pub.report:runStringTemplate` and `pub.report:runStringTemplateOnPipe`: fill a text template
//! with values (the Integration Server "DSP tag" engine, `%value%`, `%ifvar%`, `%loop%`, ...).
//!
//! The four other `pub.report` services (`runFileTemplate`, `runFileTemplateOnPipe`,
//! `runTemplate`, `runTemplateOnPipe`) read a `java.io.File` or a template stored in a server
//! package, so they are not part of this runtime.
//!
//! Checked on an Integration Server 11.1 (2026-12-17, about 250 calls). The rules below are the
//! ones this module follows; whatever was not checked is refused with an error instead of guessed.
//!
//! Tags
//! - The text is scanned from left to right. At a `%` the next `%` closes a candidate tag. If its
//!   content is a known tag the tag runs; otherwise the `%` is kept as text and the scan goes on
//!   with the next character (`100% sure`, `%%`, `% ifvar a %` and `%foo a%` stay as typed).
//!   Tag names are case sensitive. The name is followed by the space character (a tab or a new
//!   line makes it text) and more spaces may follow. `%value%` with no argument is a tag.
//! - `%elseif%` is not a tag. `%rename%`, `%invoke%`, `%endinvoke%`, `%include%`, `%validConst%`,
//!   `%onerror%` and `%endonerror%` change the pipeline or call services; they are refused. So is
//!   any tag that takes no argument and is given one, and any argument that ends with a space.
//!
//! Service
//! - `runStringTemplate` reads `$template` and `$values` and sets `$txt`. Without `$values` it
//!   does nothing (no error, no `$txt`). A `$values` that is not a document (null, a number, an
//!   array) is an empty document. The scope is `$values` only. `runStringTemplateOnPipe` reads
//!   `$template` and uses the whole pipeline as scope.
//! - A missing or null `$template` is `java.lang.NullPointerException: Cannot read field "buffer"
//!   because "this" is null`; one that is not a String is `java.lang.ClassCastException: <class>
//!   incompatible with java.lang.String`. An empty template gives an empty `$txt`.
//! - Values are never searched for tags again.
//!
//! `%value [path] [encode(E)]%`
//! - The tokens are split on spaces; the token `encode(E)` (lower case, no space inside) picks the
//!   encoder, the others joined by a space are the path. A path with a space cannot be found and
//!   gives empty text. The encoders are `none`, `html` (the default, also for an unknown name),
//!   `xml`, `htmlattr`, `url` and `javascript`, all in lower case.
//!   `html` and `xml` change `& < > " '` to `&amp; &lt; &gt; &#34; &#39;`, `htmlattr` leaves `>`;
//!   all three turn the characters XML does not allow (controls other than tab, new line and
//!   return, DEL, `U+0080`-`U+009F` except `U+0085`, `U+FFFE`, `U+FFFF`) into a space.
//!   `url` keeps `A-Za-z0-9 - _ . * @`, writes a space as `+` and the rest as UTF-8 `%XX` (each
//!   half of a surrogate pair is `%3F`). `javascript` keeps `A-Za-z0-9 _ . ,`, writes the other
//!   characters below 256 as `\xHH`, the rest of the basic plane as `\uHHHH` and leaves characters
//!   outside it as they are.
//! - Paths: `/` goes one level down, a trailing `/` is the document itself. A leading `/` starts
//!   at the root (the `$values` document, or the pipeline) whatever the scope of a `%loop%` over
//!   documents or a `%scope%` is. A segment may end in `[n]` (digits only; an index past the end
//!   gives the whole array, read at the counter, so an empty array shows as empty text).
//!   Going down stops at a value that is not a document: `a/b` is `a` when `a` is a
//!   String and the document `a` points at (the array element) when `a` is an array of documents.
//! - Text of a value: a String as it is; a number as plain text (`1.0E21` for a float);
//!   `true` / `false`; null, a missing path and a bare `%value%` outside a loop are empty. A
//!   document is `>>>BasicData:k=v,k2=>>>BasicData:z=deep<<<<<<` (empty documents, nulls and
//!   arrays inside are refused). An array is its element at the current `$index`.
//! - `$index` is always the loop counter, even when the data has a key `$index`. It is 0 before
//!   the first loop and -1 after a loop at the top level; after a loop inside a loop it is the
//!   counter of the outer loop. An array is read at the counter, so after a loop it is empty
//!   (`-1`); a counter past the end of a longer array is refused.
//!
//! `%ifvar path [-notempty | equals(X)]%` ... `%else%` ... `%endif%`
//! - The plain form is true when the value exists and is not null (an empty String, array or
//!   document counts). `-notempty` is false for an empty String or array and a missing value.
//!   `equals(X)` compares the text of the value, case sensitive; a missing value is false, and so
//!   is an array of numbers or booleans (an array that mixes them with Strings is refused).
//!   Other options are refused. `%ifvar%` with no path is false.
//! - Every `%else%` of one `%ifvar%` shows its text when the condition is false (two of them both
//!   show). An `%ifvar%` that is not closed runs to the end.
//!
//! `%loop path%` ... `%endloop%`
//! - A missing, null or empty array runs zero times. A single value runs once. An array of
//!   Strings, numbers and nulls runs once per element, the outer values stay visible, and a bare
//!   `%value%` (or `%value path%`) is the element. An array of documents runs once per document
//!   with that document as the only scope. A single document, an array of arrays and mixed arrays
//!   are refused. `%loop%` with no path runs zero times.
//!
//! `%scope path%` ... `%endscope%`: when the path is one document (also `docs[1]`) the body runs
//! with that document as the only scope; otherwise it is skipped. With no path it runs as is.
//!
//! `%switch path%` ... `%endswitch%` with `%case X%` and a bare `%case%` (the default): text
//! before the first case is dropped; a case shows its text when the value equals `X` (matching
//! does not stop, so equal cases both show); the default shows when no case before it matched. A
//! missing value only matches the default. Arrays and documents are refused, so are two
//! defaults and a `X` with a space. `%comment%` ... `%endcomment%` drops its content.
//!
//! Stray end tags: at the top level an end tag with no start (`a%endif%b`) ends the output there;
//! a bare `%else%` or `%case%` is removed. Inside a block an end tag that does not belong is
//! refused.

use std::borrow::Cow;

use serde_json::{Map, Value};

use crate::error::FlowError;
use crate::services::{check_generated_size, set, Res};
use crate::value::to_text;

/// Deepest nesting of blocks in a template.
const MAX_DEPTH: usize = 32;

/// Most nodes a template run may visit (stops a loop inside a loop from running for hours).
const MAX_STEPS: usize = 5_000_000;

/// Dispatches a `pub.report` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.report:runStringTemplate" => run(p, false),
        "pub.report:runStringTemplateOnPipe" => run(p, true),
        _ => Err(FlowError::service(format!(
            "{name} is not available: only the string templates run here"
        ))),
    }
}

fn run(p: &mut Value, on_pipe: bool) -> Res {
    if !on_pipe && p.get("$values").is_none() {
        return Ok(());
    }
    let template = match p.get("$template") {
        None | Some(Value::Null) => return Err(FlowError::service(
            "java.lang.NullPointerException: Cannot read field \"buffer\" because \"this\" is null",
        )),
        Some(Value::String(t)) => t.clone(),
        Some(other) => {
            return Err(FlowError::service(format!(
                "java.lang.ClassCastException: {} incompatible with java.lang.String",
                java_class(other)
            )))
        }
    };
    let nodes = parse(&template)?;
    let empty = Value::Object(Map::new());
    let scope: &Value = if on_pipe {
        p
    } else {
        match p.get("$values") {
            Some(v) if v.is_object() => v,
            _ => &empty,
        }
    };
    let mut r = Renderer {
        root: scope,
        out: String::new(),
        index: 0,
        loops: Vec::new(),
        steps: 0,
        blocks: 0,
    };
    r.render(&nodes, scope)?;
    let text = r.out;
    set(p, "$txt", Value::String(text))
}

/// The Java class name of a value, for the `ClassCastException` text.
fn java_class(v: &Value) -> &'static str {
    match v {
        Value::Number(n) if n.is_f64() => "java.lang.Double",
        Value::Number(_) => "java.lang.Long",
        Value::Bool(_) => "java.lang.Boolean",
        Value::Object(_) => "com.wm.data.ISMemDataImpl",
        Value::Array(a) if a.iter().all(Value::is_string) => "[Ljava.lang.String;",
        Value::Array(_) => "[Ljava.lang.Object;",
        _ => "java.lang.Object",
    }
}

fn refuse(what: &str) -> FlowError {
    FlowError::service(format!(
        "pub.report: {what} is not supported (it was not checked against Integration Server)"
    ))
}

// ----- tags and tree ---------------------------------------------------------------------

enum Tag {
    Value(String),
    IfVar(String),
    Else,
    EndIf,
    Loop(String),
    EndLoop,
    Scope(String),
    EndScope,
    Switch(String),
    Case(String),
    EndSwitch,
    Comment,
    EndComment,
}

enum Tok {
    Text(String),
    Tag(Tag),
}

#[derive(Clone, Copy)]
enum Enc {
    None,
    Html,
    Xml,
    HtmlAttr,
    Url,
    JavaScript,
}

enum Cond {
    Exists,
    NotEmpty,
    Equals(String),
}

enum Node {
    Text(String),
    Value {
        path: Option<String>,
        enc: Enc,
    },
    If {
        path: Option<String>,
        cond: Cond,
        then: Vec<Node>,
        other: Vec<Node>,
    },
    Loop {
        path: Option<String>,
        body: Vec<Node>,
    },
    Scope {
        path: Option<String>,
        body: Vec<Node>,
    },
    Switch {
        path: Option<String>,
        cases: Vec<Case>,
    },
}

struct Case {
    value: Option<String>,
    body: Vec<Node>,
}

/// Reads the content between two `%` as a tag; `None` when it is not one.
fn parse_tag(content: &str) -> Result<Option<Tag>, FlowError> {
    let name = content.split(' ').next().unwrap_or("");
    let arg = content[name.len()..].trim_start_matches(' ');
    let no_arg = |tag: Tag| {
        if arg.is_empty() {
            Ok(Some(tag))
        } else {
            Err(refuse(&format!("%{name}% with an argument")))
        }
    };
    let with_arg = |make: fn(String) -> Tag| {
        if arg.ends_with(' ') {
            Err(refuse(&format!(
                "%{name}% with an argument that ends in a space"
            )))
        } else {
            Ok(Some(make(arg.to_string())))
        }
    };
    match name {
        "value" => with_arg(Tag::Value),
        "ifvar" => with_arg(Tag::IfVar),
        "loop" => with_arg(Tag::Loop),
        "scope" => with_arg(Tag::Scope),
        "switch" => with_arg(Tag::Switch),
        "case" => Ok(Some(Tag::Case(arg.trim_matches(' ').to_string()))),
        "else" => no_arg(Tag::Else),
        "endif" => no_arg(Tag::EndIf),
        "endloop" => no_arg(Tag::EndLoop),
        "endscope" => no_arg(Tag::EndScope),
        "endswitch" => no_arg(Tag::EndSwitch),
        "comment" => no_arg(Tag::Comment),
        "endcomment" => no_arg(Tag::EndComment),
        "rename" | "invoke" | "endinvoke" | "include" | "validConst" | "onerror" | "endonerror" => {
            Err(refuse(&format!("%{name}%")))
        }
        _ => Ok(None),
    }
}

fn tokenize(t: &str) -> Result<Vec<Tok>, FlowError> {
    let mut toks = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    while i < t.len() {
        let Some(off) = t[i..].find('%') else {
            text.push_str(&t[i..]);
            break;
        };
        let start = i + off;
        text.push_str(&t[i..start]);
        let Some(len) = t[start + 1..].find('%') else {
            text.push_str(&t[start..]);
            break;
        };
        match parse_tag(&t[start + 1..start + 1 + len])? {
            Some(tag) => {
                if !text.is_empty() {
                    toks.push(Tok::Text(std::mem::take(&mut text)));
                }
                toks.push(Tok::Tag(tag));
                i = start + len + 2;
            }
            None => {
                text.push('%');
                i = start + 1;
            }
        }
    }
    if !text.is_empty() {
        toks.push(Tok::Text(text));
    }
    Ok(toks)
}

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    Top,
    If,
    Loop,
    Scope,
    Switch,
}

/// Why a block ended.
enum Stop {
    Eof,
    Else,
    EndIf,
    EndLoop,
    EndScope,
    EndSwitch,
    Case(String),
    /// A stray end tag at the top level: the output ends here.
    Truncate,
}

struct Parser {
    toks: std::vec::IntoIter<Tok>,
}

fn parse(template: &str) -> Result<Vec<Node>, FlowError> {
    let mut parser = Parser {
        toks: tokenize(template)?.into_iter(),
    };
    Ok(parser.block(Ctx::Top, 0)?.0)
}

impl Parser {
    fn block(&mut self, ctx: Ctx, depth: usize) -> Result<(Vec<Node>, Stop), FlowError> {
        if depth > MAX_DEPTH {
            return Err(FlowError::service(format!(
                "the template nests blocks deeper than {MAX_DEPTH} levels"
            )));
        }
        let mut nodes = Vec::new();
        while let Some(tok) = self.toks.next() {
            let tag = match tok {
                Tok::Text(t) => {
                    nodes.push(Node::Text(t));
                    continue;
                }
                Tok::Tag(tag) => tag,
            };
            match tag {
                Tag::Value(arg) => nodes.push(value_node(&arg)?),
                Tag::IfVar(arg) => {
                    let (path, cond) = ifvar_parts(&arg)?;
                    let (then, mut stop) = self.block(Ctx::If, depth + 1)?;
                    let mut other = Vec::new();
                    while matches!(stop, Stop::Else) {
                        let (mut more, next) = self.block(Ctx::If, depth + 1)?;
                        other.append(&mut more);
                        stop = next;
                    }
                    nodes.push(Node::If {
                        path,
                        cond,
                        then,
                        other,
                    });
                }
                Tag::Loop(arg) => {
                    let (body, _) = self.block(Ctx::Loop, depth + 1)?;
                    nodes.push(Node::Loop {
                        path: opt_path(&arg),
                        body,
                    });
                }
                Tag::Scope(arg) => {
                    let (body, _) = self.block(Ctx::Scope, depth + 1)?;
                    nodes.push(Node::Scope {
                        path: opt_path(&arg),
                        body,
                    });
                }
                Tag::Switch(arg) => nodes.push(self.switch(&arg, depth + 1)?),
                Tag::Comment => self.skip_comment()?,
                Tag::Else => match ctx {
                    Ctx::If => return Ok((nodes, Stop::Else)),
                    Ctx::Top => {}
                    _ => return Err(refuse("%else% outside an %ifvar%")),
                },
                Tag::Case(arg) => match ctx {
                    Ctx::Switch => return Ok((nodes, Stop::Case(arg))),
                    Ctx::Top => {}
                    _ => return Err(refuse("%case% outside a %switch%")),
                },
                Tag::EndIf => return end_tag(ctx, Ctx::If, nodes, Stop::EndIf),
                Tag::EndLoop => return end_tag(ctx, Ctx::Loop, nodes, Stop::EndLoop),
                Tag::EndScope => return end_tag(ctx, Ctx::Scope, nodes, Stop::EndScope),
                Tag::EndSwitch => return end_tag(ctx, Ctx::Switch, nodes, Stop::EndSwitch),
                Tag::EndComment => return end_tag(ctx, Ctx::Top, nodes, Stop::Truncate),
            }
        }
        Ok((nodes, Stop::Eof))
    }

    fn switch(&mut self, arg: &str, depth: usize) -> Result<Node, FlowError> {
        let (_, mut stop) = self.block(Ctx::Switch, depth)?;
        let mut cases = Vec::new();
        let mut defaults = 0;
        while let Stop::Case(x) = stop {
            if x.contains(' ') {
                return Err(refuse("a %case% value with a space"));
            }
            let (body, next) = self.block(Ctx::Switch, depth)?;
            let value = if x.is_empty() {
                defaults += 1;
                None
            } else {
                Some(x)
            };
            cases.push(Case { value, body });
            stop = next;
        }
        if defaults > 1 {
            return Err(refuse("two default cases in one %switch%"));
        }
        Ok(Node::Switch {
            path: opt_path(arg),
            cases,
        })
    }

    /// Drops everything up to `%endcomment%` (or the end of the template).
    fn skip_comment(&mut self) -> Result<(), FlowError> {
        for tok in self.toks.by_ref() {
            match tok {
                Tok::Tag(Tag::EndComment) => return Ok(()),
                Tok::Tag(Tag::Comment) => return Err(refuse("a %comment% inside a %comment%")),
                // The server stops at an end tag it cannot match, even inside a comment.
                Tok::Tag(
                    Tag::EndIf
                    | Tag::EndLoop
                    | Tag::EndScope
                    | Tag::EndSwitch
                    | Tag::Else
                    | Tag::Case(_),
                ) => return Err(refuse("an end tag, %else% or %case% inside a %comment%")),
                _ => {}
            }
        }
        Ok(())
    }
}

/// An end tag closes its own block; at the top level a stray one ends the output; anywhere else
/// it is refused.
fn end_tag(
    ctx: Ctx,
    own: Ctx,
    nodes: Vec<Node>,
    stop: Stop,
) -> Result<(Vec<Node>, Stop), FlowError> {
    if ctx == own && ctx != Ctx::Top {
        Ok((nodes, stop))
    } else if ctx == Ctx::Top {
        Ok((nodes, Stop::Truncate))
    } else {
        Err(refuse("an end tag that does not close the open block"))
    }
}

fn opt_path(arg: &str) -> Option<String> {
    if arg.is_empty() {
        None
    } else {
        Some(arg.to_string())
    }
}

fn parse_enc(name: &str) -> Enc {
    match name {
        "none" => Enc::None,
        "xml" => Enc::Xml,
        "htmlattr" => Enc::HtmlAttr,
        "url" => Enc::Url,
        "javascript" => Enc::JavaScript,
        _ => Enc::Html,
    }
}

fn value_node(arg: &str) -> Result<Node, FlowError> {
    let mut enc = None;
    let mut path = Vec::new();
    for t in arg.split(' ').filter(|t| !t.is_empty()) {
        match t.strip_prefix("encode(").and_then(|r| r.strip_suffix(')')) {
            Some(name) => {
                if enc.is_some() {
                    return Err(refuse("two encode() options in one %value%"));
                }
                enc = Some(parse_enc(name));
            }
            None => path.push(t),
        }
    }
    Ok(Node::Value {
        path: if path.is_empty() {
            None
        } else {
            Some(path.join(" "))
        },
        enc: enc.unwrap_or(Enc::Html),
    })
}

fn ifvar_parts(arg: &str) -> Result<(Option<String>, Cond), FlowError> {
    let toks: Vec<&str> = arg.split(' ').filter(|t| !t.is_empty()).collect();
    let path_ok = |p: &str| {
        if p.starts_with('-') || p.starts_with('!') {
            Err(refuse("an %ifvar% option in front of the path"))
        } else {
            Ok(Some(p.to_string()))
        }
    };
    match toks.as_slice() {
        [] => Ok((None, Cond::Exists)),
        [p] => Ok((path_ok(p)?, Cond::Exists)),
        [p, "-notempty"] => Ok((path_ok(p)?, Cond::NotEmpty)),
        [p, opt] if opt.len() >= 8 && opt.starts_with("equals(") && opt.ends_with(')') => {
            Ok((path_ok(p)?, Cond::Equals(opt[7..opt.len() - 1].to_string())))
        }
        _ => Err(refuse("this %ifvar% option")),
    }
}

// ----- values ----------------------------------------------------------------------------

/// Splits `name[n]`; the index is digits only.
fn split_segment(seg: &str) -> Result<(&str, Option<usize>), FlowError> {
    if !seg.contains('[') && !seg.contains(']') {
        return Ok((seg, None));
    }
    let bad = || refuse("this index in a path");
    let open = seg.rfind('[').ok_or_else(bad)?;
    if !seg.ends_with(']') {
        return Err(bad());
    }
    let name = &seg[..open];
    let digits = &seg[open + 1..seg.len() - 1];
    if name.is_empty()
        || name.contains(['[', ']'])
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    Ok((name, Some(digits.parse().map_err(|_| bad())?)))
}

/// Finds `path` in `scope`; a path with a leading `/` starts at `root` (the values document, or
/// the pipeline) whatever the scope is. `None` when it is not there.
fn resolve<'a>(
    scope: &'a Value,
    root: &'a Value,
    path: &str,
    index: i64,
) -> Result<Option<Cow<'a, Value>>, FlowError> {
    if path.contains(' ') {
        return Ok(None);
    }
    let p = path.strip_prefix('/').unwrap_or(path);
    let scope = if p.len() < path.len() { root } else { scope };
    if p == "$index" {
        // A String on the server too: a loop over it runs once.
        return Ok(Some(Cow::Owned(Value::String(index.to_string()))));
    }
    if let Some(rest) = p.strip_prefix("$index") {
        if rest.starts_with('/') || rest.starts_with('[') {
            return Err(refuse("a path below $index"));
        }
    }
    let mut segs: Vec<&str> = p.split('/').collect();
    if segs.len() > 1 && segs.last() == Some(&"") {
        segs.pop();
    }
    if segs.iter().any(|s| s.is_empty()) {
        return Err(refuse("an empty segment in a path"));
    }
    let mut cur: &'a Value = scope;
    for (i, seg) in segs.iter().enumerate() {
        let (name, at) = split_segment(seg)?;
        let Some(mut v) = cur.get(name) else {
            return Ok(None);
        };
        if let Some(n) = at {
            let Value::Array(a) = v else {
                return Err(refuse("an index on a value that is not an array"));
            };
            // An index past the end gives the whole array, which is then read at the counter.
            if let Some(e) = a.get(n) {
                v = e;
            }
        }
        if i + 1 == segs.len() || !v.is_object() {
            return Ok(Some(Cow::Borrowed(v)));
        }
        cur = v;
    }
    Ok(None)
}

fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some(String::new()),
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Some(to_text(v)),
        _ => None,
    }
}

fn document_text(o: &Map<String, Value>) -> Result<String, FlowError> {
    if o.is_empty() {
        return Err(refuse("the text of an empty document"));
    }
    let mut parts = Vec::new();
    for (k, v) in o {
        let t = match v {
            Value::Null | Value::Array(_) => {
                return Err(refuse("the text of a document with a null or an array"))
            }
            Value::Object(inner) => document_text(inner)?,
            other => to_text(other),
        };
        parts.push(format!("{k}={t}"));
    }
    Ok(format!(">>>BasicData:{}<<<", parts.join(",")))
}

/// The text `%value%` shows for `v` (before encoding). An array is read at `index`.
fn text_of(v: &Value, index: i64) -> Result<String, FlowError> {
    match v {
        Value::Object(o) => document_text(o),
        Value::Array(a) => {
            if a.is_empty() || index < 0 {
                return Ok(String::new());
            }
            match a.get(index as usize) {
                Some(Value::Object(o)) => document_text(o),
                Some(e) => {
                    scalar_text(e).ok_or_else(|| refuse("the text of an array inside an array"))
                }
                None => Err(refuse("a loop counter past the end of an array")),
            }
        }
        other => Ok(scalar_text(other).unwrap_or_default()),
    }
}

fn encode(text: &str, enc: Enc) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match enc {
            Enc::None => out.push(c),
            Enc::Html | Enc::Xml | Enc::HtmlAttr => match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' if matches!(enc, Enc::HtmlAttr) => out.push('>'),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&#34;"),
                '\'' => out.push_str("&#39;"),
                // Characters XML does not allow (and the C0, DEL and C1 controls it discourages) become a space.
                '\u{0}'..='\u{8}'
                | '\u{b}'
                | '\u{c}'
                | '\u{e}'..='\u{1f}'
                | '\u{7f}'..='\u{84}'
                | '\u{86}'..='\u{9f}'
                | '\u{fffe}'
                | '\u{ffff}' => out.push(' '),
                _ => out.push(c),
            },
            Enc::Url => {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '*' | '@') {
                    out.push(c);
                } else if c == ' ' {
                    out.push('+');
                } else if (c as u32) > 0xFFFF {
                    out.push_str("%3F%3F");
                } else {
                    let mut buf = [0u8; 4];
                    for b in c.encode_utf8(&mut buf).bytes() {
                        out.push_str(&format!("%{b:02X}"));
                    }
                }
            }
            Enc::JavaScript => {
                let n = c as u32;
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ',') || n > 0xFFFF {
                    out.push(c);
                } else if n < 256 {
                    out.push_str(&format!("\\x{n:02X}"));
                } else {
                    out.push_str(&format!("\\u{n:04X}"));
                }
            }
        }
    }
    out
}

// ----- running ---------------------------------------------------------------------------

struct Frame {
    path: String,
    idx: i64,
    docs: bool,
    /// `Renderer::blocks` when the loop started.
    blocks: usize,
}

struct Renderer<'r> {
    /// What a path with a leading `/` starts from.
    root: &'r Value,
    out: String,
    index: i64,
    loops: Vec<Frame>,
    steps: usize,
    /// How many `%ifvar%`, `%scope%` and `%switch%` bodies are open.
    blocks: usize,
}

impl Renderer<'_> {
    fn step(&mut self) -> Res {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(FlowError::service(format!(
                "the template needs more than {MAX_STEPS} steps"
            )));
        }
        Ok(())
    }

    fn push(&mut self, t: &str) -> Res {
        check_generated_size(self.out.len() + t.len())?;
        self.out.push_str(t);
        Ok(())
    }

    fn render(&mut self, nodes: &[Node], scope: &Value) -> Res {
        for node in nodes {
            self.step()?;
            match node {
                Node::Text(t) => self.push(t)?,
                Node::Value { path, enc } => {
                    let text = self.value_text(scope, path.as_deref())?;
                    self.push(&encode(&text, *enc))?;
                }
                Node::If {
                    path,
                    cond,
                    then,
                    other,
                } => {
                    let branch = if self.test(scope, path.as_deref(), cond)? {
                        then
                    } else {
                        other
                    };
                    self.in_block(branch, scope)?;
                }
                Node::Loop { path, body } => self.run_loop(scope, path.as_deref(), body)?,
                Node::Scope { path, body } => match path {
                    None => self.in_block(body, scope)?,
                    Some(p) => {
                        if let Some(v) = resolve(scope, self.root, p, self.index)? {
                            if v.is_object() {
                                self.in_block(body, &v)?;
                            }
                        }
                    }
                },
                Node::Switch { path, cases } => self.run_switch(scope, path.as_deref(), cases)?,
            }
        }
        Ok(())
    }

    /// Renders the body of an `%ifvar%`, `%scope%` or `%switch%` case.
    fn in_block(&mut self, body: &[Node], scope: &Value) -> Res {
        self.blocks += 1;
        let r = self.render(body, scope);
        self.blocks -= 1;
        r
    }

    fn value_text(&self, scope: &Value, path: Option<&str>) -> Result<String, FlowError> {
        let path = match path {
            Some(p) => p,
            // A bare %value% is the loop's value; it is empty outside a loop, in a loop over
            // documents and inside an %ifvar%, %scope% or %switch% that the loop holds.
            None => match self.loops.last() {
                Some(f) if !f.docs && f.blocks == self.blocks => &f.path,
                _ => return Ok(String::new()),
            },
        };
        match resolve(scope, self.root, path, self.index)? {
            None => Ok(String::new()),
            Some(v) => text_of(&v, self.index),
        }
    }

    fn test(&self, scope: &Value, path: Option<&str>, cond: &Cond) -> Result<bool, FlowError> {
        let Some(path) = path else {
            return Ok(false);
        };
        let Some(v) = resolve(scope, self.root, path, self.index)? else {
            return Ok(false);
        };
        if v.is_null() {
            return Ok(false);
        }
        // An array of numbers or booleans never equals anything on the server; one that mixes
        // them with Strings was not checked.
        if let (Cond::Equals(_), Value::Array(a)) = (cond, &*v) {
            // An empty array equals nothing; the counter is -1 after a loop, which fails to read.
            if a.is_empty() {
                return Ok(false);
            }
            if self.index < 0 {
                return Err(FlowError::service(format!(
                    "Array index out of range: {}",
                    self.index
                )));
            }
            if a.iter().any(|e| e.is_number() || e.is_boolean()) {
                if a.iter().any(Value::is_string) {
                    return Err(refuse(
                        "equals() on an array that mixes Strings and numbers",
                    ));
                }
                return Ok(false);
            }
        }
        Ok(match cond {
            Cond::Exists => true,
            Cond::NotEmpty => match &*v {
                Value::String(s) => !s.is_empty(),
                Value::Array(a) => !a.is_empty(),
                _ => true,
            },
            Cond::Equals(x) => text_of(&v, self.index)? == *x,
        })
    }

    fn run_loop(&mut self, scope: &Value, path: Option<&str>, body: &[Node]) -> Res {
        if let Some(p) = path {
            if p.ends_with(']') {
                return Err(refuse("a loop over a path that ends in an index"));
            }
            let found = resolve(scope, self.root, p, self.index)?;
            match found.as_deref() {
                // One String: the body runs once and the counter stays as it is.
                Some(Value::String(_)) => return self.iteration(p, 0, false, false, body, scope),
                Some(Value::Array(a)) if !a.is_empty() => {
                    let docs = a.iter().all(Value::is_object);
                    if !docs && !a.iter().all(|e| !e.is_object() && !e.is_array()) {
                        return Err(refuse("a loop over an array of arrays or mixed values"));
                    }
                    for (i, item) in a.iter().enumerate() {
                        let scope = if docs { item } else { scope };
                        self.iteration(p, i, docs, true, body, scope)?;
                    }
                }
                Some(Value::Object(_)) => return Err(refuse("a loop over one document")),
                // Missing, null, a number, a boolean and an empty array: no run.
                _ => {}
            }
        }
        // After the loop the counter is the enclosing loop's (0 in a loop over one String), or -1.
        self.index = self.loops.last().map_or(-1, |f| f.idx);
        Ok(())
    }

    fn iteration(
        &mut self,
        path: &str,
        i: usize,
        docs: bool,
        counts: bool,
        body: &[Node],
        scope: &Value,
    ) -> Res {
        self.step()?;
        if counts {
            self.index = i as i64;
        }
        self.loops.push(Frame {
            path: path.to_string(),
            idx: i as i64,
            docs,
            blocks: self.blocks,
        });
        let r = self.render(body, scope);
        self.loops.pop();
        r
    }

    fn run_switch(&mut self, scope: &Value, path: Option<&str>, cases: &[Case]) -> Res {
        let text = match path {
            None => None,
            Some(p) if p.ends_with(']') => {
                return Err(refuse("a %switch% over a path that ends in an index"))
            }
            Some(p) => match resolve(scope, self.root, p, self.index)? {
                None => None,
                Some(v) => match &*v {
                    Value::Null => None,
                    Value::Array(_) | Value::Object(_) => {
                        return Err(refuse("a %switch% over an array or a document"))
                    }
                    other => Some(to_text(other)),
                },
            },
        };
        let mut matched = false;
        for c in cases {
            match &c.value {
                Some(x) => {
                    if text.as_deref() == Some(x.as_str()) {
                        matched = true;
                        self.in_block(&c.body, scope)?;
                    }
                }
                None => {
                    if !matched {
                        self.in_block(&c.body, scope)?;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tpl(t: &str, values: Value) -> Result<String, String> {
        let mut p = json!({"$template": t, "$values": values});
        call("pub.report:runStringTemplate", &mut p)
            .map(|_| p["$txt"].as_str().unwrap_or("<none>").to_string())
            .map_err(|e| e.to_string())
    }

    fn ok(t: &str, values: Value) -> String {
        tpl(t, values).unwrap()
    }

    #[test]
    fn unknown_tags_and_stray_percent_stay_text() {
        let v = json!({"a": "1"});
        assert_eq!(ok("100% sure", v.clone()), "100% sure");
        assert_eq!(ok("%%", v.clone()), "%%");
        assert_eq!(ok("%foo a%", v.clone()), "%foo a%");
        assert_eq!(ok("% ifvar a %", v.clone()), "% ifvar a %");
        assert_eq!(ok("%Value a%", v.clone()), "%Value a%");
        assert_eq!(ok("%value\ta%", v.clone()), "%value\ta%");
        assert_eq!(ok("%foo %value a%", v.clone()), "%foo 1");
        assert_eq!(ok("%elseif a%2", v), "%elseif a%2");
    }

    #[test]
    fn value_paths() {
        let v = json!({"a": "x", "n": {"b": "deep", "c.d": "dot"}, "arr": ["p", "q"], "num": 5,
            "f": 1.5, "t": true, "nul": null, "e": []});
        assert_eq!(
            ok("%value a%|%value /a%|%value n/b%", v.clone()),
            "x|x|deep"
        );
        assert_eq!(ok("%value n/c.d%|%value a/zz%", v.clone()), "dot|x");
        assert_eq!(
            ok("%value num%|%value f%|%value t%", v.clone()),
            "5|1.5|true"
        );
        assert_eq!(
            ok("[%value nul%][%value zz%][%value e%][%value%]", v.clone()),
            "[][][][]"
        );
        assert_eq!(
            ok("%value arr%|%value arr[1]%|%value arr[9]%", v.clone()),
            "p|q|p"
        );
        assert_eq!(ok("%value a b%", v.clone()), "");
        assert_eq!(
            ok("%value n/%", v.clone()),
            "&gt;&gt;&gt;BasicData:b=deep,c.d=dot&lt;&lt;&lt;"
        );
        assert!(tpl("%value arr[x]%", v.clone())
            .unwrap_err()
            .contains("not supported"));
        assert!(tpl("%value a//b%", v)
            .unwrap_err()
            .contains("not supported"));
    }

    #[test]
    fn encoders() {
        let v =
            json!({"a": "<b> & \"q\" 'x'", "u": "a b/\u{e9}\u{20ac}", "j": "a-b \u{e9}\u{100}"});
        assert_eq!(
            ok("%value a%", v.clone()),
            "&lt;b&gt; &amp; &#34;q&#34; &#39;x&#39;"
        );
        assert_eq!(ok("%value a encode(none)%", v.clone()), "<b> & \"q\" 'x'");
        assert_eq!(
            ok("%value encode(htmlattr) a%", v.clone()),
            "&lt;b> &amp; &#34;q&#34; &#39;x&#39;"
        );
        assert_eq!(
            ok("%value a encode(bogus)%", v.clone()),
            ok("%value a%", v.clone())
        );
        assert_eq!(
            ok("%value a encode(NONE)%", v.clone()),
            ok("%value a%", v.clone())
        );
        assert_eq!(
            ok("%value u encode(url)%", v.clone()),
            "a+b%2F%C3%A9%E2%82%AC"
        );
        assert_eq!(
            ok("%value j encode(javascript)%", v.clone()),
            "a\\x2Db\\x20\\xE9\\u0100"
        );
        assert!(tpl("%value a encode(url) encode(none)%", v).is_err());
    }

    #[test]
    fn ifvar_else_and_equals() {
        let v = json!({"a": "x", "e": "", "n": null, "arr": [], "d": {}});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%ifvar a%Y%else%N%endif%"), "Y");
        assert_eq!(t("%ifvar zz%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar n%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar e%Y%else%N%endif%"), "Y");
        assert_eq!(
            t("%ifvar arr%Y%else%N%endif%|%ifvar d%Y%else%N%endif%"),
            "Y|Y"
        );
        assert_eq!(t("%ifvar e -notempty%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar arr -notempty%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar d -notempty%Y%else%N%endif%"), "Y");
        assert_eq!(t("%ifvar a equals(x)%Y%else%N%endif%"), "Y");
        assert_eq!(t("%ifvar a equals(X)%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar e equals()%Y%else%N%endif%"), "Y");
        assert_eq!(t("%ifvar zz equals()%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar zz%1%else%2%else%3%endif%"), "23");
        assert_eq!(t("%ifvar a%1%else%2%else%3%endif%"), "1");
        assert_eq!(t("%ifvar%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar a%open"), "open");
        assert_eq!(t("%ifvar a%1%ifvar zz%2%else%3%endif%4%endif%"), "134");
        assert!(tpl("%ifvar a -eq(1)%x%endif%", v.clone()).is_err());
        assert!(tpl("%ifvar !a%x%endif%", v.clone()).is_err());
        assert!(tpl("%ifvar a equals(a b)%x%endif%", v).is_err());
    }

    #[test]
    fn loops_and_the_counter() {
        let v = json!({"arr": ["x", "y", "z"], "one": "s", "e": [], "outer": "o",
            "docs": [{"k": "p"}, {"k": "q", "outer": "no"}], "nul": ["a", null]});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%loop arr%[%value%]%endloop%"), "[x][y][z]");
        assert_eq!(t("%loop arr%[%value arr%]%endloop%"), "[x][y][z]");
        assert_eq!(t("%loop arr%[%value $index%]%endloop%"), "[0][1][2]");
        assert_eq!(t("%loop one%[%value%]%endloop%"), "[s]");
        assert_eq!(
            t("%loop e%x%endloop%%loop zz%x%endloop%%loop%x%endloop%"),
            ""
        );
        assert_eq!(t("[%value $index%]"), "[0]");
        assert_eq!(
            t("%loop arr%%endloop%[%value $index%][%value arr%]"),
            "[-1][]"
        );
        assert_eq!(
            t("%loop arr%%loop arr%i%endloop%[%value $index%]%endloop%"),
            "iii[0]iii[1]iii[2]"
        );
        assert_eq!(
            t("%loop arr%%loop e%%endloop%[%value $index%]%endloop%"),
            "[0][1][2]"
        );
        assert_eq!(t("%loop arr%%value outer%%endloop%"), "ooo");
        assert_eq!(
            t("%loop arr%%ifvar arr equals(y)%Y%else%.%endif%%endloop%"),
            ".Y."
        );
        assert_eq!(
            t("%loop docs%[%value k%%value outer%%value $index%]%endloop%"),
            "[p0][qno1]"
        );
        assert_eq!(t("%loop docs%[%value%]%endloop%"), "[][]");
        assert_eq!(t("%loop docs%%endloop%[%value $index%]"), "[-1]");
        assert_eq!(t("%loop nul%[%value%]%endloop%"), "[a][]");
        assert_eq!(t("%loop arr%a%endloop%|%loop arr%b%endloop%"), "aaa|bbb");
        assert!(tpl("%loop docs[0]%x%endloop%", v.clone()).is_err());
        assert!(tpl("%loop arr%%value docs%%endloop%", v)
            .unwrap_err()
            .contains("past the end"));
    }

    #[test]
    fn absolute_paths_start_at_the_root() {
        let v = json!({"a": "1", "arr": ["p", "q"], "docs": [{"a": "in"}, {"k": "d1"}],
            "d": {"a": "da", "m": {"a": "ma"}}});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(
            t("%loop docs%[%value a%|%value /a%]%endloop%"),
            "[in|1][|1]"
        );
        assert_eq!(
            t("%scope d%[%value a%|%value /a%|%value /d/a%|%value m/a%]%endscope%"),
            "[da|1|da|ma]"
        );
        assert_eq!(
            t("%scope d%%ifvar /a equals(1)%Y%else%N%endif%%ifvar /m%Y%else%N%endif%%endscope%"),
            "YN"
        );
        assert_eq!(
            t("%scope d%%loop /arr%[%value%]%endloop%%endscope%"),
            "[p][q]"
        );
        assert_eq!(
            t("%scope d%%scope /d/m%[%value a%]%endscope%%endscope%"),
            "[ma]"
        );
        assert_eq!(
            t("%scope d%%switch /a%%case 1%Y%case%N%endswitch%%endscope%"),
            "Y"
        );
        let mut p =
            json!({"$template": "%scope d%%value /top%%endscope%", "top": "T", "d": {"x": "1"}});
        call("pub.report:runStringTemplateOnPipe", &mut p).unwrap();
        assert_eq!(p["$txt"], "T");
    }

    #[test]
    fn index_past_the_end_is_the_whole_array() {
        let v = json!({"arr": ["p", "q"], "e": []});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(
            t("%loop arr%[%value arr[9]%]%endloop%[%value arr[9]%]"),
            "[p][q][]"
        );
        assert_eq!(
            t("%loop arr%[%value arr[1]%]%endloop%[%value arr[1]%]"),
            "[q][q][q]"
        );
        assert_eq!(t("[%value e[0]%]"), "[]");
    }

    #[test]
    fn equals_on_arrays_of_numbers_is_false() {
        let v = json!({"nums": [1, 2], "bools": [true], "mix": ["a", 1], "n": 5});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%ifvar nums equals(1)%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar bools equals(true)%Y%else%N%endif%"), "N");
        assert_eq!(t("%ifvar n equals(5)%Y%else%N%endif%"), "Y");
        assert_eq!(
            t("%loop nums%[%value%]%endloop%%loop nums%%ifvar nums equals(2)%Y%else%.%endif%%endloop%"),
            "[1][2].."
        );
        assert!(tpl("%ifvar mix equals(a)%Y%endif%", v).is_err());
        let v = json!({"arr": ["p", "q"], "emp": []});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%ifvar emp equals()%Y%else%N%endif%"), "N");
        assert_eq!(
            t("%loop emp%%endloop%%ifvar emp equals()%Y%else%N%endif%"),
            "N"
        );
        assert_eq!(
            t("%loop emp%%endloop%%ifvar arr[0] equals(p)%Y%else%N%endif%"),
            "Y"
        );
        for tpl_text in [
            "%loop emp%%endloop%%ifvar arr equals(p)%Y%endif%",
            "%loop emp%%endloop%%ifvar arr[9] equals(p)%Y%endif%",
        ] {
            assert!(tpl(tpl_text, v.clone())
                .unwrap_err()
                .contains("Array index out of range: -1"));
        }
    }

    #[test]
    fn loop_over_mixed_and_nested_arrays_is_refused() {
        let e = |v: Value| tpl("%loop a%x%endloop%", v).unwrap_err();
        assert!(e(json!({"a": [[1], [2]]})).contains("not supported"));
        assert!(e(json!({"a": [{"k": 1}, "s"]})).contains("not supported"));
        assert!(e(json!({"a": {"k": 1}})).contains("not supported"));
    }

    #[test]
    fn scope_blocks() {
        let v = json!({"a": "outer", "n": {"b": "in"}, "docs": [{"b": "d0"}, {"b": "d1"}], "arr": ["s"]});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%scope n%[%value b%][%value a%]%endscope%"), "[in][]");
        assert_eq!(t("%scope docs[1]%[%value b%]%endscope%"), "[d1]");
        assert_eq!(
            t("%scope docs%x%endscope%%scope arr%x%endscope%%scope zz%x%endscope%"),
            ""
        );
        assert_eq!(t("%scope%[%value a%]%endscope%"), "[outer]");
    }

    #[test]
    fn switch_blocks() {
        let v = json!({"a": "1", "arr": ["1"]});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("%switch a%drop%case 1%A%case 2%B%endswitch%"), "A");
        assert_eq!(t("%switch a%%case 1%A%case 1%B%endswitch%"), "AB");
        assert_eq!(t("%switch a%%case 1%A%case%D%case 1%B%endswitch%"), "AB");
        assert_eq!(t("%switch a%%case 2%A%case%D%case 3%B%endswitch%"), "D");
        assert_eq!(t("%switch zz%%case 1%A%case%D%endswitch%"), "D");
        assert_eq!(t("%switch a%%case default%X%endswitch%"), "");
        assert_eq!(
            t("%switch a%%case 1%%switch a%%case 1%in%endswitch%%endswitch%"),
            "in"
        );
        assert_eq!(t("a%case 1%b"), "ab");
        assert!(tpl("%switch arr%%case 1%A%endswitch%", v.clone()).is_err());
        assert!(tpl("%switch a%%case%A%case%B%endswitch%", v.clone()).is_err());
        assert!(tpl("%switch a%%case a b%A%endswitch%", v).is_err());
    }

    #[test]
    fn comments_and_stray_tags() {
        let v = json!({"a": "1"});
        let t = |s: &str| ok(s, v.clone());
        assert_eq!(t("a%comment%%value a%%ifvar a%%endcomment%b"), "ab");
        assert_eq!(t("a%comment%rest"), "a");
        assert_eq!(t("a%endif%b"), "a");
        assert_eq!(t("a%endloop%b"), "a");
        assert_eq!(t("a%endcomment%b"), "a");
        assert_eq!(t("a%else%b"), "ab");
        assert!(tpl("%ifvar a%x%endloop%", v.clone()).is_err());
        assert!(tpl("%loop a%x%else%y%endloop%", v.clone()).is_err());
        assert!(tpl("%comment%%comment%%endcomment%", v.clone()).is_err());
        assert!(tpl("%else x%", v).is_err());
    }

    #[test]
    fn tags_that_change_the_pipeline_are_refused() {
        let v = json!({"a": "1"});
        for tag in [
            "%rename a b%",
            "%invoke x%",
            "%endinvoke%",
            "%include f%",
            "%validConst a%",
            "%onerror%",
            "%endonerror%",
        ] {
            assert!(
                tpl(tag, v.clone()).unwrap_err().contains("not supported"),
                "{tag}"
            );
        }
    }

    #[test]
    fn service_input_rules() {
        let mut p = json!({"$template": "x"});
        call("pub.report:runStringTemplate", &mut p).unwrap();
        assert!(p.get("$txt").is_none(), "no $values: nothing happens");
        for values in [json!(null), json!(5), json!([{"a": "1"}])] {
            assert_eq!(ok("x%value a%", values), "x");
        }
        assert_eq!(ok("", json!({})), "");
        let npe = |p: Value| {
            let mut p = p;
            call("pub.report:runStringTemplate", &mut p)
                .unwrap_err()
                .to_string()
        };
        assert!(npe(json!({"$values": {}})).contains("NullPointerException"));
        assert!(npe(json!({"$template": null, "$values": {}})).contains("NullPointerException"));
        assert!(npe(json!({"$template": 5, "$values": {}}))
            .contains("java.lang.Long incompatible with java.lang.String"));
        assert!(npe(json!({"$template": 1.5, "$values": {}})).contains("java.lang.Double"));
        assert!(npe(json!({"$template": true, "$values": {}})).contains("java.lang.Boolean"));
        assert!(npe(json!({"$template": {"a": 1}, "$values": {}}))
            .contains("com.wm.data.ISMemDataImpl"));
        assert!(npe(json!({"$template": ["a"], "$values": {}})).contains("[Ljava.lang.String;"));
    }

    #[test]
    fn on_pipe_reads_the_whole_pipeline() {
        let mut p = json!({"$template": "%value name% / %value $template%", "name": "Ann"});
        call("pub.report:runStringTemplateOnPipe", &mut p).unwrap();
        assert_eq!(p["$txt"], "Ann / %value name% / %value $template%");
        let mut q = json!({});
        assert!(call("pub.report:runStringTemplateOnPipe", &mut q)
            .unwrap_err()
            .to_string()
            .contains("NullPointerException"));
    }

    #[test]
    fn values_are_not_searched_for_tags() {
        assert_eq!(
            ok(
                "%value a encode(none)%",
                json!({"a": "%value b%", "b": "no"})
            ),
            "%value b%"
        );
    }

    #[test]
    fn limits() {
        let deep = "%ifvar a%".repeat(40);
        assert!(tpl(&deep, json!({"a": "1"}))
            .unwrap_err()
            .contains("deeper"));
        let big: Vec<Value> = (0..2000).map(|_| json!("x")).collect();
        let t = "%loop a%%loop a%%loop a%x%endloop%%endloop%%endloop%";
        let e = tpl(t, json!({"a": big})).unwrap_err();
        assert!(e.contains("steps") || e.contains("limit"), "{e}");
    }

    #[test]
    fn the_other_report_services_are_not_here() {
        let mut p = json!({});
        assert!(call("pub.report:runFileTemplate", &mut p).is_err());
    }
}
