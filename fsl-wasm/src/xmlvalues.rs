//! The webMethods XMLValues format of `pub.document:documentToXMLValues` and
//! `pub.document:XMLValuesToDocument`.
//!
//! The layout comes from output of a real Integration Server (Designer, 3 Dec 2026) for a
//! document holding a String, a String list, an empty String, a String table, a document, a
//! document list and an Integer. Only what that sample shows is supported: Strings, Integers
//! (32-bit), documents, String lists, String tables (two levels) and document lists. Anything
//! else (null, booleans, other numbers, empty documents or lists, mixed lists) is a service
//! error, because the real encoding of those is not known.
//!
//! Not verified against a server: which characters are escaped (`&`, `<` and `>` are, quotes
//! in text are not), and whether the text ends with a line break (it does not here).

use serde_json::{Map, Value};

use crate::error::FlowError;
use crate::xml::{parse_xml, XmlElement, XmlNode, MAX_XML_DEPTH};

const RECORD_CLASS: &str = "com.wm.util.Values";

/// Deepest document nesting; the decoder's XML parser stops at `MAX_XML_DEPTH` levels, and the
/// root and one array level count against it.
const MAX_DEPTH: usize = MAX_XML_DEPTH - 4;

fn unsupported(what: &str, field: &str) -> FlowError {
    FlowError::service(format!(
        "documentToXMLValues: {what} is not supported (field '{field}')"
    ))
}

fn escape(s: &str, quotes: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quotes => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

// ----- encoding ----------------------------------------------------------------------------

/// Encodes a document as an XMLValues string.
pub fn encode(doc: &Value) -> Result<String, FlowError> {
    let fields = match doc {
        Value::Object(o) if !o.is_empty() => o,
        _ => {
            return Err(FlowError::service(
                "documentToXMLValues: document must be a document with at least one field",
            ))
        }
    };
    let mut out =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<Values version=\"2.0\">\n");
    emit_fields(&mut out, fields, 1)?;
    out.push_str("</Values>");
    Ok(out)
}

fn pad(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn emit_fields(
    out: &mut String,
    fields: &Map<String, Value>,
    level: usize,
) -> Result<(), FlowError> {
    if level > MAX_DEPTH {
        return Err(FlowError::service(
            "documentToXMLValues: the document is nested too deeply",
        ));
    }
    for (name, v) in fields {
        emit(out, Some(name), v, level)?;
    }
    Ok(())
}

/// ` name="..."` for a named member, nothing for a list item.
fn name_attr(name: Option<&str>) -> String {
    name.map(|n| format!(" name=\"{}\"", escape(n, true)))
        .unwrap_or_default()
}

fn emit(out: &mut String, name: Option<&str>, v: &Value, level: usize) -> Result<(), FlowError> {
    let label = name.unwrap_or("(list item)");
    let attr = name_attr(name);
    match v {
        Value::String(t) => {
            pad(out, level);
            out.push_str(&format!("<value{attr}>{}</value>\n", escape(t, false)));
        }
        Value::Number(n) => {
            let int = n.as_i64().and_then(|i| i32::try_from(i).ok());
            let Some(i) = int else {
                return Err(unsupported("a number that is not a 32-bit integer", label));
            };
            pad(out, level);
            out.push_str(&format!("<number{attr} type=\"Integer\">{i}</number>\n"));
        }
        Value::Object(o) => {
            if o.is_empty() {
                return Err(unsupported("an empty document", label));
            }
            pad(out, level);
            out.push_str(&format!("<record{attr} javaclass=\"{RECORD_CLASS}\">\n"));
            emit_fields(out, o, level + 1)?;
            pad(out, level);
            out.push_str("</record>\n");
        }
        Value::Array(items) => emit_array(out, &attr, label, items, level)?,
        Value::Null => return Err(unsupported("null", label)),
        Value::Bool(_) => return Err(unsupported("a boolean", label)),
    }
    Ok(())
}

fn emit_array(
    out: &mut String,
    attr: &str,
    label: &str,
    items: &[Value],
    level: usize,
) -> Result<(), FlowError> {
    if level > MAX_DEPTH {
        return Err(FlowError::service(
            "documentToXMLValues: the document is nested too deeply",
        ));
    }
    let all = |f: &dyn Fn(&Value) -> bool| !items.is_empty() && items.iter().all(f);
    let is_strings = |v: &Value| v.is_string();
    let strings_row =
        |v: &Value| matches!(v, Value::Array(r) if !r.is_empty() && r.iter().all(is_strings));
    let is_document = |v: &Value| matches!(v, Value::Object(o) if !o.is_empty());
    if all(&is_strings) {
        pad(out, level);
        out.push_str(&format!("<array{attr} type=\"value\" depth=\"1\">\n"));
        for v in items {
            emit(out, None, v, level + 1)?;
        }
    } else if all(&strings_row) {
        pad(out, level);
        out.push_str(&format!("<array{attr} type=\"value\" depth=\"2\">\n"));
        for row in items {
            pad(out, level + 1);
            out.push_str("<array type=\"value\" depth=\"1\">\n");
            for v in row.as_array().into_iter().flatten() {
                emit(out, None, v, level + 2)?;
            }
            pad(out, level + 1);
            out.push_str("</array>\n");
        }
    } else if all(&is_document) {
        pad(out, level);
        out.push_str(&format!("<array{attr} type=\"record\" depth=\"1\">\n"));
        for v in items {
            emit(out, None, v, level + 1)?;
        }
    } else {
        return Err(unsupported(
            "this list (only non-empty lists of Strings, of String lists or of documents)",
            label,
        ));
    }
    pad(out, level);
    out.push_str("</array>\n");
    Ok(())
}

// ----- decoding ----------------------------------------------------------------------------

/// Decodes an XMLValues string into a document.
pub fn decode(text: &str) -> Result<Value, FlowError> {
    let root = parse_xml(text)?;
    if root.name != "Values" {
        return Err(FlowError::service(format!(
            "XMLValuesToDocument: the root element is <{}>, not <Values>",
            root.name
        )));
    }
    Ok(Value::Object(decode_fields(&root)?))
}

fn bad(msg: String) -> FlowError {
    FlowError::service(format!("XMLValuesToDocument: {msg}"))
}

fn child_elements(el: &XmlElement) -> Result<Vec<&XmlElement>, FlowError> {
    let mut out = Vec::new();
    for c in &el.children {
        match c {
            XmlNode::Element(e) => out.push(e),
            XmlNode::Text(t) if !t.trim().is_empty() => {
                return Err(bad(format!("unexpected text inside <{}>", el.name)))
            }
            XmlNode::Text(_) => {}
        }
    }
    Ok(out)
}

fn decode_fields(el: &XmlElement) -> Result<Map<String, Value>, FlowError> {
    let mut fields = Map::new();
    for child in child_elements(el)? {
        let name = child
            .attributes
            .get("name")
            .ok_or_else(|| bad(format!("<{}> has no name", child.name)))?;
        fields.insert(name.clone(), decode_member(child)?);
    }
    Ok(fields)
}

fn text_of(el: &XmlElement) -> String {
    el.children
        .iter()
        .filter_map(|c| match c {
            XmlNode::Text(t) => Some(t.as_str()),
            XmlNode::Element(_) => None,
        })
        .collect()
}

fn decode_member(el: &XmlElement) -> Result<Value, FlowError> {
    match el.name.as_str() {
        "value" => Ok(Value::String(text_of(el))),
        "number" => {
            let kind = el.attributes.get("type").map(String::as_str).unwrap_or("");
            if kind != "Integer" {
                return Err(bad(format!("number type '{kind}' is not supported")));
            }
            let text = text_of(el);
            text.trim()
                .parse::<i32>()
                .map(Value::from)
                .map_err(|_| bad(format!("'{text}' is not an Integer")))
        }
        "record" => Ok(Value::Object(decode_fields(el)?)),
        "array" => decode_array(el),
        other => Err(bad(format!("<{other}> is not supported"))),
    }
}

fn decode_array(el: &XmlElement) -> Result<Value, FlowError> {
    let attr = |n: &str| el.attributes.get(n).map(String::as_str).unwrap_or("");
    let (kind, depth) = (attr("type"), attr("depth"));
    let items = child_elements(el)?;
    let expected = match (kind, depth) {
        ("value", "1") => "value",
        ("value", "2") => "array",
        ("record", "1") => "record",
        _ => {
            return Err(bad(format!(
                "array of type '{kind}' and depth '{depth}' is not supported"
            )))
        }
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if item.name != expected {
            return Err(bad(format!(
                "<{}> found in a list that holds <{expected}>",
                item.name
            )));
        }
        out.push(if expected == "array" {
            let row_ok = item.attributes.get("type").map(String::as_str) == Some("value")
                && item.attributes.get("depth").map(String::as_str) == Some("1");
            if !row_ok {
                return Err(bad(
                    "a String table row must be a value list of depth 1".into()
                ));
            }
            decode_array(item)?
        } else {
            decode_member(item)?
        });
    }
    Ok(Value::Array(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Output of a real Integration Server for `sample_doc()`.
    fn sample_xml() -> String {
        [
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>",
            "",
            "<Values version=\"2.0\">",
            "  <value name=\"string\">abc</value>",
            "  <array name=\"stringList\" type=\"value\" depth=\"1\">",
            "    <value>a</value>",
            "    <value>b</value>",
            "    <value>c</value>",
            "  </array>",
            "  <value name=\"empty\"></value>",
            "  <array name=\"stringtable\" type=\"value\" depth=\"2\">",
            "    <array type=\"value\" depth=\"1\">",
            "      <value>sds</value>",
            "      <value>dsdd</value>",
            "      <value>sds</value>",
            "    </array>",
            "    <array type=\"value\" depth=\"1\">",
            "      <value>sds</value>",
            "      <value>sds</value>",
            "      <value>dsds</value>",
            "    </array>",
            "  </array>",
            "  <record name=\"document\" javaclass=\"com.wm.util.Values\">",
            "    <value name=\"anotherstring\">abc</value>",
            "  </record>",
            "  <array name=\"documentlist\" type=\"record\" depth=\"1\">",
            "    <record javaclass=\"com.wm.util.Values\">",
            "      <record name=\"document\" javaclass=\"com.wm.util.Values\">",
            "        <value name=\"anotherstring\">a</value>",
            "      </record>",
            "    </record>",
            "    <record javaclass=\"com.wm.util.Values\">",
            "      <record name=\"document\" javaclass=\"com.wm.util.Values\">",
            "        <value name=\"anotherstring\">b</value>",
            "      </record>",
            "    </record>",
            "  </array>",
            "  <number name=\"object\" type=\"Integer\">12</number>",
            "</Values>",
        ]
        .join("\n")
    }

    fn sample_doc() -> Value {
        json!({
            "string": "abc",
            "stringList": ["a", "b", "c"],
            "empty": "",
            "stringtable": [["sds", "dsdd", "sds"], ["sds", "sds", "dsds"]],
            "document": {"anotherstring": "abc"},
            "documentlist": [
                {"document": {"anotherstring": "a"}},
                {"document": {"anotherstring": "b"}}
            ],
            "object": 12
        })
    }

    #[test]
    fn encodes_like_integration_server() {
        assert_eq!(encode(&sample_doc()).unwrap(), sample_xml());
        let simple = encode(&json!({"name": "Luis"})).unwrap();
        assert_eq!(
            simple,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<Values version=\"2.0\">\n  <value name=\"name\">Luis</value>\n</Values>"
        );
    }

    #[test]
    fn decodes_what_integration_server_wrote() {
        assert_eq!(decode(&sample_xml()).unwrap(), sample_doc());
    }

    #[test]
    fn special_characters_round_trip() {
        let doc = json!({"t": "Ann & Bob <x> \"q\" 'z'", "a&b": "1"});
        let xml = encode(&doc).unwrap();
        assert!(xml.contains("Ann &amp; Bob &lt;x&gt; \"q\" 'z'"), "{xml}");
        assert_eq!(decode(&xml).unwrap(), doc);
    }

    #[test]
    fn refuses_what_the_sample_does_not_show() {
        for doc in [
            json!({"a": null}),
            json!({"a": true}),
            json!({"a": 1.5}),
            json!({"a": 3_000_000_000_i64}),
            json!({"a": []}),
            json!({"a": {}}),
            json!({"a": ["x", 1]}),
            json!({"a": [["x"], "y"]}),
            json!({"a": [[["x"]]]}),
            json!({"a": [[{"k": "v"}]]}),
            json!({}),
            json!("text"),
        ] {
            assert!(encode(&doc).is_err(), "{doc}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        for text in [
            "",
            "<Other/>",
            "<Values version=\"2.0\"><value>no name</value></Values>",
            "<Values><number name=\"n\" type=\"Double\">1.5</number></Values>",
            "<Values><number name=\"n\" type=\"Integer\">x</number></Values>",
            "<Values><null name=\"n\"/></Values>",
            "<Values><array name=\"n\" type=\"value\" depth=\"3\"></array></Values>",
            "<Values><array name=\"n\" type=\"value\" depth=\"1\"><record/></array></Values>",
            "<Values>stray text</Values>",
        ] {
            assert!(decode(text).is_err(), "{text}");
        }
        assert_eq!(decode("<Values/>").unwrap(), json!({}));
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let mut doc = json!({"leaf": "x"});
        for _ in 0..200 {
            doc = json!({ "d": doc });
        }
        assert!(encode(&doc).is_err());
    }
}
