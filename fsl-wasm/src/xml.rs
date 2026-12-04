//! XML parser and converter for webMethods pub.xml services.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

use crate::error::FlowError;

#[derive(Debug, Clone, PartialEq)]
pub struct XmlElement {
    pub name: String,
    pub attributes: BTreeMap<String, String>,
    pub children: Vec<XmlNode>,
    /// System identifier of the DOCTYPE declaration. Only the document root carries it.
    pub system_id: Option<String>,
    /// Public identifier of the DOCTYPE declaration. Only the document root carries it.
    pub public_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum XmlNode {
    Element(XmlElement),
    Text(String),
}

impl XmlElement {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            attributes: BTreeMap::new(),
            children: Vec::new(),
            system_id: None,
            public_id: None,
        }
    }

    /// Converts this element into an internal JSON-compatible representation.
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("$type".to_string(), Value::String("xmlNode".to_string()));
        map.insert("name".to_string(), Value::String(self.name.clone()));

        let mut attrs = Map::new();
        for (k, v) in &self.attributes {
            attrs.insert(k.clone(), Value::String(v.clone()));
        }
        map.insert("attributes".to_string(), Value::Object(attrs));
        if let Some(id) = &self.system_id {
            map.insert("systemID".to_string(), Value::String(id.clone()));
        }
        if let Some(id) = &self.public_id {
            map.insert("publicID".to_string(), Value::String(id.clone()));
        }

        let mut children = Vec::new();
        for child in &self.children {
            match child {
                XmlNode::Element(el) => children.push(el.to_json_value()),
                XmlNode::Text(t) => {
                    let mut tm = Map::new();
                    tm.insert("$type".to_string(), Value::String("xmlText".to_string()));
                    tm.insert("text".to_string(), Value::String(t.clone()));
                    children.push(Value::Object(tm));
                }
            }
        }
        map.insert("children".to_string(), Value::Array(children));
        Value::Object(map)
    }

    /// Reconstructs an XmlElement from the internal JSON representation.
    pub fn from_json_value(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let name = obj.get("name")?.as_str()?;
        let mut el = XmlElement::new(name);
        el.system_id = obj
            .get("systemID")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        el.public_id = obj
            .get("publicID")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        if let Some(Value::Object(attrs)) = obj.get("attributes") {
            for (k, v) in attrs {
                if let Some(s) = v.as_str() {
                    el.attributes.insert(k.clone(), s.to_string());
                }
            }
        }

        if let Some(Value::Array(children)) = obj.get("children") {
            for child in children {
                if let Some(c_obj) = child.as_object() {
                    match c_obj.get("$type").and_then(|t| t.as_str()) {
                        Some("xmlNode") => {
                            if let Some(child_el) = XmlElement::from_json_value(child) {
                                el.children.push(XmlNode::Element(child_el));
                            }
                        }
                        Some("xmlText") => {
                            if let Some(text) = c_obj.get("text").and_then(|t| t.as_str()) {
                                el.children.push(XmlNode::Text(text.to_string()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        Some(el)
    }
}

/// Deepest element nesting accepted. The parser and the conversions to and from documents
/// recurse, and a WebAssembly stack is only 1 MiB. The same value is serde_json's own default
/// limit for JSON.
pub const MAX_XML_DEPTH: usize = 128;

pub fn parse_xml(input: &str) -> Result<XmlElement, FlowError> {
    let mut parser = XmlParser::new(input);
    parser.parse_document()
}

/// Reads the public and system identifiers from the text after `<!DOCTYPE`
/// (`name SYSTEM "sid"`, `name PUBLIC "pid" "sid"`). Anything else gives `(None, None)`.
fn doctype_ids(header: &str) -> (Option<String>, Option<String>) {
    fn literal(s: &str) -> Option<(String, &str)> {
        let s = s.trim_start();
        let quote = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let rest = &s[1..];
        let end = rest.find(quote)?;
        Some((rest[..end].to_string(), &rest[end + 1..]))
    }
    let mut parts = header.trim_start().splitn(2, char::is_whitespace);
    let _name = parts.next();
    let rest = parts.next().unwrap_or("").trim_start();
    if let Some(after) = rest.strip_prefix("SYSTEM") {
        return (None, literal(after).map(|(sid, _)| sid));
    }
    if let Some(after) = rest.strip_prefix("PUBLIC") {
        if let Some((pid, after)) = literal(after) {
            return (Some(pid), literal(after).map(|(sid, _)| sid));
        }
    }
    (None, None)
}

struct XmlParser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    /// (public id, system id) of the DOCTYPE declaration, when there was one.
    doctype_ids: (Option<String>, Option<String>),
}

impl XmlParser {
    fn new(input: &str) -> Self {
        Self {
            chars: input.chars().collect(),
            pos: 0,
            depth: 0,
            doctype_ids: (None, None),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn starts_with(&self, s: &str) -> bool {
        let sc: Vec<char> = s.chars().collect();
        if self.pos + sc.len() > self.chars.len() {
            return false;
        }
        &self.chars[self.pos..self.pos + sc.len()] == sc.as_slice()
    }

    fn parse_document(&mut self) -> Result<XmlElement, FlowError> {
        self.skip_whitespace();
        while self.pos < self.chars.len() {
            if self.starts_with("<?") {
                self.skip_prolog_or_pi()?;
            } else if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<!DOCTYPE") || self.starts_with("<!doctype") {
                self.skip_doctype()?;
            } else if self.starts_with("<") {
                let mut root = self.parse_element()?;
                root.public_id = self.doctype_ids.0.take();
                root.system_id = self.doctype_ids.1.take();
                return Ok(root);
            } else {
                return Err(FlowError::service(format!(
                    "Unexpected character at position {}",
                    self.pos
                )));
            }
            self.skip_whitespace();
        }
        Err(FlowError::service("No root XML element found"))
    }

    fn skip_prolog_or_pi(&mut self) -> Result<(), FlowError> {
        self.pos += 2; // skip <?
        while self.pos < self.chars.len() {
            if self.starts_with("?>") {
                self.pos += 2;
                return Ok(());
            }
            self.pos += 1;
        }
        Err(FlowError::service("Unclosed <? processing instruction"))
    }

    fn skip_comment(&mut self) -> Result<(), FlowError> {
        self.pos += 4; // skip <!--
        while self.pos < self.chars.len() {
            if self.starts_with("-->") {
                self.pos += 3;
                return Ok(());
            }
            self.pos += 1;
        }
        Err(FlowError::service("Unclosed <!-- comment"))
    }

    fn skip_doctype(&mut self) -> Result<(), FlowError> {
        self.pos += 9; // skip <!DOCTYPE
        let start = self.pos;
        let mut depth = 1;
        while self.pos < self.chars.len() && depth > 0 {
            if self.starts_with("<") {
                depth += 1;
            } else if self.starts_with(">") {
                depth -= 1;
            }
            self.pos += 1;
        }
        let header: String = self.chars[start..self.pos].iter().collect();
        self.doctype_ids = doctype_ids(&header);
        Ok(())
    }

    fn parse_element(&mut self) -> Result<XmlElement, FlowError> {
        if self.depth >= MAX_XML_DEPTH {
            return Err(FlowError::service(format!(
                "XML elements are nested more than {MAX_XML_DEPTH} levels deep"
            )));
        }
        self.depth += 1;
        let result = self.parse_element_inner();
        self.depth -= 1;
        result
    }

    fn parse_element_inner(&mut self) -> Result<XmlElement, FlowError> {
        if !self.starts_with("<") {
            return Err(FlowError::service("Expected '<'"));
        }
        self.pos += 1; // skip <
        self.skip_whitespace();

        let name = self.parse_tag_name()?;
        let mut element = XmlElement::new(&name);

        loop {
            self.skip_whitespace();
            if self.starts_with("/>") {
                self.pos += 2;
                return Ok(element);
            }
            if self.starts_with(">") {
                self.pos += 1;
                break;
            }
            if self.pos >= self.chars.len() {
                return Err(FlowError::service(format!("Unclosed tag <{name}>")));
            }

            let (attr_name, attr_val) = self.parse_attribute()?;
            element.attributes.insert(attr_name, attr_val);
        }

        // Parse children and content until </name>
        let closing_tag = format!("</{name}>");
        let mut text_buf = String::new();

        while self.pos < self.chars.len() {
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<![CDATA[") {
                self.pos += 9; // skip <![CDATA[
                let mut cdata = String::new();
                let mut found = false;
                while self.pos < self.chars.len() {
                    if self.starts_with("]]>") {
                        self.pos += 3;
                        found = true;
                        break;
                    }
                    cdata.push(self.chars[self.pos]);
                    self.pos += 1;
                }
                if !found {
                    return Err(FlowError::service("Unclosed CDATA section"));
                }
                text_buf.push_str(&cdata);
            } else if self.starts_with(&closing_tag) {
                if !text_buf.trim().is_empty() {
                    element
                        .children
                        .push(XmlNode::Text(decode_entities(&text_buf)));
                    text_buf.clear();
                }
                self.pos += closing_tag.chars().count();
                return Ok(element);
            } else if self.starts_with("</") {
                return Err(FlowError::service(format!(
                    "Mismatched closing tag for <{name}>"
                )));
            } else if self.starts_with("<") {
                if !text_buf.trim().is_empty() {
                    element
                        .children
                        .push(XmlNode::Text(decode_entities(&text_buf)));
                    text_buf.clear();
                } else {
                    text_buf.clear();
                }
                let child = self.parse_element()?;
                element.children.push(XmlNode::Element(child));
            } else {
                text_buf.push(self.chars[self.pos]);
                self.pos += 1;
            }
        }

        Err(FlowError::service(format!("Unclosed tag <{name}>")))
    }

    fn parse_tag_name(&mut self) -> Result<String, FlowError> {
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' || c == '-' || c == ':' || c == '.' {
                name.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        if name.is_empty() {
            return Err(FlowError::service("Expected tag name"));
        }
        Ok(name)
    }

    fn parse_attribute(&mut self) -> Result<(String, String), FlowError> {
        let name = self.parse_tag_name()?;
        self.skip_whitespace();
        if !self.starts_with("=") {
            return Err(FlowError::service(format!(
                "Expected '=' after attribute '{name}'"
            )));
        }
        self.pos += 1; // skip =
        self.skip_whitespace();

        let quote = self.peek();
        let val = if quote == Some('"') || quote == Some('\'') {
            let q = quote.unwrap();
            self.pos += 1;
            let mut val_str = String::new();
            while let Some(c) = self.peek() {
                if c == q {
                    self.pos += 1;
                    break;
                }
                val_str.push(c);
                self.pos += 1;
            }
            decode_entities(&val_str)
        } else {
            let mut val_str = String::new();
            while let Some(c) = self.peek() {
                if c.is_whitespace() || c == '>' || c == '/' {
                    break;
                }
                val_str.push(c);
                self.pos += 1;
            }
            decode_entities(&val_str)
        };

        Ok((name, val))
    }
}

pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            let mut entity = String::new();
            let mut found_semi = false;
            while let Some(&nc) = chars.peek() {
                if nc == ';' {
                    chars.next();
                    found_semi = true;
                    break;
                }
                if nc.is_whitespace() || entity.len() > 10 {
                    break;
                }
                entity.push(chars.next().unwrap());
            }
            if found_semi {
                match entity.as_str() {
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "amp" => out.push('&'),
                    "quot" => out.push('"'),
                    "apos" => out.push('\''),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&entity[2..], 16) {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ if entity.starts_with('#') => {
                        if let Ok(code) = entity[1..].parse::<u32>() {
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            } else {
                                out.push('&');
                                out.push_str(&entity);
                                out.push(';');
                            }
                        } else {
                            out.push('&');
                            out.push_str(&entity);
                            out.push(';');
                        }
                    }
                    _ => {
                        out.push('&');
                        out.push_str(&entity);
                        out.push(';');
                    }
                }
            } else {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn encode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

/// Converts an XmlElement to an IData Document (Value::Object).
pub fn xml_element_to_document(
    el: &XmlElement,
    attr_prefix: &str,
    make_arrays: bool,
    arrays: &[String],
    documents: &[String],
) -> Value {
    let mut root_map = Map::new();
    let body_val = convert_element_content(el, attr_prefix, make_arrays, arrays, documents);
    root_map.insert(el.name.clone(), body_val);
    Value::Object(root_map)
}

fn convert_element_content(
    el: &XmlElement,
    attr_prefix: &str,
    make_arrays: bool,
    arrays: &[String],
    documents: &[String],
) -> Value {
    let mut child_elements: Vec<&XmlElement> = Vec::new();
    let mut text_content = String::new();

    for child in &el.children {
        match child {
            XmlNode::Element(child_el) => child_elements.push(child_el),
            XmlNode::Text(t) => {
                if !text_content.is_empty() {
                    text_content.push(' ');
                }
                text_content.push_str(t.trim());
            }
        }
    }

    let has_attrs = !el.attributes.is_empty();
    let has_children = !child_elements.is_empty();
    let is_doc_forced = documents.contains(&el.name);

    if !has_attrs && !has_children && !is_doc_forced {
        return Value::String(text_content);
    }

    let mut map = Map::new();

    // Attributes
    for (k, v) in &el.attributes {
        map.insert(format!("{attr_prefix}{k}"), Value::String(v.clone()));
    }

    if has_children {
        // Group children by tag name
        let mut grouped: BTreeMap<&str, Vec<&XmlElement>> = BTreeMap::new();
        for child in &child_elements {
            grouped.entry(&child.name).or_default().push(child);
        }

        for (tag_name, items) in grouped {
            let is_array = items.len() > 1
                || (make_arrays && items.len() > 1)
                || arrays.iter().any(|a| a == tag_name);
            if is_array {
                let list: Vec<Value> = items
                    .iter()
                    .map(|item| {
                        convert_element_content(item, attr_prefix, make_arrays, arrays, documents)
                    })
                    .collect();
                map.insert(tag_name.to_string(), Value::Array(list));
            } else if let Some(item) = items.first() {
                let item_val =
                    convert_element_content(item, attr_prefix, make_arrays, arrays, documents);
                map.insert(tag_name.to_string(), item_val);
            }
        }

        if !text_content.is_empty() {
            map.insert("*body".to_string(), Value::String(text_content));
        }
    } else if (has_attrs || is_doc_forced) && !text_content.is_empty() {
        map.insert("*body".to_string(), Value::String(text_content));
    }

    Value::Object(map)
}

/// Converts an IData Document (Value::Object) to an XML string.
pub fn document_to_xml(
    doc: &Value,
    attr_prefix: &str,
    add_header: bool,
    pretty: bool,
) -> Result<String, FlowError> {
    let mut out = String::new();
    if add_header {
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        if pretty {
            out.push('\n');
        }
    }

    if let Some(obj) = doc.as_object() {
        for (tag, val) in obj {
            serialize_value_to_xml(&mut out, tag, val, attr_prefix, pretty, 0)?;
        }
    } else {
        return Err(FlowError::service("document input must be an Object"));
    }

    Ok(out)
}

fn serialize_value_to_xml(
    out: &mut String,
    tag: &str,
    val: &Value,
    attr_prefix: &str,
    pretty: bool,
    indent: usize,
) -> Result<(), FlowError> {
    match val {
        Value::Array(arr) => {
            for item in arr {
                serialize_value_to_xml(out, tag, item, attr_prefix, pretty, indent)?;
            }
        }
        Value::Object(obj) => {
            if pretty && indent > 0 {
                out.push_str(&"  ".repeat(indent));
            }
            out.push('<');
            out.push_str(tag);

            // Extract attributes
            let mut attrs = Vec::new();
            let mut children = Vec::new();
            let mut body: Option<&str> = None;

            for (k, v) in obj {
                if let Some(attr_name) = k.strip_prefix(attr_prefix) {
                    let attr_val = match v {
                        Value::String(s) => s.clone(),
                        _ => v.to_string(),
                    };
                    attrs.push((attr_name, attr_val));
                } else if k == "*body" {
                    if let Some(s) = v.as_str() {
                        body = Some(s);
                    }
                } else {
                    children.push((k, v));
                }
            }

            for (k, v) in attrs {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&encode_entities(&v));
                out.push('"');
            }

            if children.is_empty() && body.is_none() {
                out.push_str("/>");
                if pretty {
                    out.push('\n');
                }
                return Ok(());
            }

            out.push('>');

            if !children.is_empty() {
                if pretty {
                    out.push('\n');
                }
                for (child_tag, child_val) in children {
                    serialize_value_to_xml(
                        out,
                        child_tag,
                        child_val,
                        attr_prefix,
                        pretty,
                        indent + 1,
                    )?;
                }
                if let Some(b) = body {
                    if pretty {
                        out.push_str(&"  ".repeat(indent + 1));
                    }
                    out.push_str(&encode_entities(b));
                    if pretty {
                        out.push('\n');
                    }
                }
                if pretty {
                    out.push_str(&"  ".repeat(indent));
                }
            } else if let Some(b) = body {
                out.push_str(&encode_entities(b));
            }

            out.push_str("</");
            out.push_str(tag);
            out.push('>');
            if pretty {
                out.push('\n');
            }
        }
        _ => {
            if pretty && indent > 0 {
                out.push_str(&"  ".repeat(indent));
            }
            out.push('<');
            out.push_str(tag);
            out.push('>');
            let s = match val {
                Value::String(s) => s.clone(),
                _ => val.to_string(),
            };
            out.push_str(&encode_entities(&s));
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
            if pretty {
                out.push('\n');
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_simple_xml_and_converts_to_doc() {
        let xml = "<root><greeting>Hello WebAssembly</greeting></root>";
        let el = parse_xml(xml).unwrap();
        assert_eq!(el.name, "root");

        let doc = xml_element_to_document(&el, "@", true, &[], &[]);
        assert_eq!(
            doc,
            json!({
                "root": {
                    "greeting": "Hello WebAssembly"
                }
            })
        );
    }

    #[test]
    fn parses_xml_with_attributes_and_repeating_tags() {
        let xml = r#"<catalog id="c1">
            <item id="1">Book</item>
            <item id="2">Pen</item>
        </catalog>"#;
        let el = parse_xml(xml).unwrap();
        let doc = xml_element_to_document(&el, "@", true, &[], &[]);
        assert_eq!(
            doc,
            json!({
                "catalog": {
                    "@id": "c1",
                    "item": [
                        { "@id": "1", "*body": "Book" },
                        { "@id": "2", "*body": "Pen" }
                    ]
                }
            })
        );
    }

    #[test]
    fn converts_doc_to_xml() {
        let doc = json!({
            "root": {
                "@version": "1.0",
                "message": "Hello"
            }
        });
        let xml = document_to_xml(&doc, "@", false, false).unwrap();
        assert_eq!(
            xml,
            r#"<root version="1.0"><message>Hello</message></root>"#
        );
    }
}
