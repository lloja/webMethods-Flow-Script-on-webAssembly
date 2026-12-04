use std::fmt;

/// An error raised while parsing or running a flow.
///
/// `name` is a short category ("ParseError", "ServiceException", "FlowException") and
/// `message` is the text a `CATCH` block can read through `pub.flow:getLastFailureCaught`.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowError {
    pub name: String,
    pub message: String,
}

impl FlowError {
    pub fn new(name: &str, message: impl Into<String>) -> Self {
        FlowError {
            name: name.to_string(),
            message: message.into(),
        }
    }

    /// Error raised by a service implementation.
    pub fn service(message: impl Into<String>) -> Self {
        Self::new("ServiceException", message)
    }

    /// Error raised by the flow engine itself (exit with failure, step limit, ...).
    pub fn flow(message: impl Into<String>) -> Self {
        Self::new("FlowException", message)
    }

    pub fn parse(line: usize, col: usize, message: impl Into<String>) -> Self {
        Self::new(
            "ParseError",
            format!("{} (line {}, column {})", message.into(), line, col),
        )
    }

    /// Parse error formatted with a source snippet and caret indicator pointing to the error column.
    pub fn parse_with_source(
        src: &str,
        line: usize,
        col: usize,
        message: impl Into<String>,
    ) -> Self {
        let msg = message.into();
        let header = format!("{} (line {}, column {})", msg, line, col);
        let snippet = format_snippet(src, line, col);
        let full_message = if snippet.is_empty() {
            header
        } else {
            format!("{}\n{}", header, snippet)
        };
        Self::new("ParseError", full_message)
    }
}

/// Formats a source snippet showing the offending line and a caret (`^`) pointing to `col`.
pub fn format_snippet(src: &str, line: usize, col: usize) -> String {
    if line == 0 {
        return String::new();
    }
    let Some(line_text) = src.lines().nth(line - 1) else {
        return String::new();
    };
    let width = line.to_string().len().max(2);
    let mut caret_prefix = String::new();
    let col_zero = col.saturating_sub(1);
    let mut chars_seen = 0;
    for c in line_text.chars() {
        if chars_seen >= col_zero {
            break;
        }
        if c == '\t' {
            caret_prefix.push('\t');
        } else {
            caret_prefix.push(' ');
        }
        chars_seen += 1;
    }
    if col_zero > chars_seen {
        caret_prefix.push_str(&" ".repeat(col_zero - chars_seen));
    }
    format!(
        "{:>width$} | {}\n{:>width$} | {}{}",
        line,
        line_text,
        "",
        caret_prefix,
        "^",
        width = width
    )
}

impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name, self.message)
    }
}

impl std::error::Error for FlowError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_snippet_simple() {
        let src = "service myService {\n  MAP { set a = 1 }\n}";
        let snip = format_snippet(src, 2, 9);
        assert_eq!(snip, " 2 |   MAP { set a = 1 }\n   |         ^");
    }

    #[test]
    fn format_snippet_with_tabs() {
        let src = "service myService {\n\t\tMAP { set a = 1 }\n}";
        let snip = format_snippet(src, 2, 3);
        assert_eq!(snip, " 2 | \t\tMAP { set a = 1 }\n   | \t\t^");
    }

    #[test]
    fn parse_with_source_includes_snippet() {
        let src = "service myService {\n  invalidSyntax\n}";
        let err = FlowError::parse_with_source(src, 2, 3, "unexpected token");
        assert_eq!(err.name, "ParseError");
        assert!(err
            .message
            .starts_with("unexpected token (line 2, column 3)"));
        assert!(err.message.contains(" 2 |   invalidSyntax"));
        assert!(err.message.contains("   |   ^"));
    }
}
