//! Crystal Reports custom function declaration parser (`Function (params) body`).
//!
//! A report-level custom function stores its full declaration — parameter list plus body — as a
//! single source string in either Crystal or Basic syntax:
//!
//! - Crystal syntax: `Function (NumberVar x, Optional StringVar label := "") ...`
//! - Basic syntax: `Function (x As Number, Optional label As String) ... MyFunc = ... End Function`
//!
//! [`parse_custom_function`] peels off the header and parameter list, parses any default argument
//! expressions and the body with [`crate::parse`], and normalizes Basic-syntax return-variable
//! assignments (`MyFunc = expr`) so the resulting AST evaluates directly on the bytecode VM via
//! [`crate::eval::vm::run_with_locals`].

use crate::ast::{Node, NodeKind};
use crate::parser::{parse, Diagnostic, Severity};
use crate::token::Syntax;

/// One parameter declared in a custom function header.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomFunctionParam {
    /// Parameter identifier, lowercased to match Crystal's case-insensitive variable lookup.
    pub name: String,
    /// Whether the parameter was marked `Optional` (or carries an explicit default expression).
    pub optional: bool,
    /// Parsed default-value expression when the parameter specifies `:= expr` / `= expr`.
    pub default: Option<Node>,
}

/// A parsed custom function: its ordered parameter declarations and executable body AST.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomFunctionDef {
    /// Parameters in declaration order.
    pub params: Vec<CustomFunctionParam>,
    /// The compiled-ready body AST.
    pub body: Node,
}

/// Parse a Crystal or Basic custom-function source declaration (`Function (args) body`) into its
/// parameter list and body AST, returning any parse diagnostics alongside the result.
///
/// `name` is the custom function's registered name (used in Basic syntax to recognize `name = expr`
/// return assignments). Returns `(None, diags)` if `src` does not begin with a recognizable
/// `Function (...)` header.
pub fn parse_custom_function(
    name: &str,
    src: &str,
    syntax: Syntax,
) -> (Option<CustomFunctionDef>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let Some((params_src, body_raw)) = split_function_header(src) else {
        diags.push(Diagnostic {
            severity: Severity::Error,
            start: 0,
            end: src.len(),
            message: format!("custom function `{name}` is missing a `Function (...)` header"),
        });
        return (None, diags);
    };

    let mut params = Vec::new();
    for raw_param in split_top_level_commas(params_src) {
        let trimmed = raw_param.trim();
        if trimmed.is_empty() {
            continue;
        }
        match parse_param(trimmed, syntax, &mut diags) {
            Some(p) => params.push(p),
            None => diags.push(Diagnostic {
                severity: Severity::Error,
                start: 0,
                end: 0,
                message: format!("custom function `{name}`: could not parse parameter `{trimmed}`"),
            }),
        }
    }

    let body_src = match syntax {
        Syntax::Basic => strip_basic_end_function(body_raw),
        Syntax::Crystal => body_raw,
    };
    let (mut body, body_diags) = parse(body_src, syntax);
    diags.extend(body_diags);

    // In Basic syntax, a custom function returns by assigning to its own function name (e.g.
    // `MyFunc = result`) or to the implicit `formula` variable (already handled by `parse`).
    if syntax == Syntax::Basic
        && !name.is_empty()
        && !assigns_var(&body, "formula")
        && assigns_var(&body, name)
    {
        let span = body.span;
        let ret = Node::new(NodeKind::Ident(name.to_string()), span);
        body = Node::new(NodeKind::Seq(vec![body, ret]), span);
    }

    (Some(CustomFunctionDef { params, body }), diags)
}

/// Skip leading whitespace and Crystal (`//`) or Basic (`'` / `Rem`) line comments, returning the
/// remaining slice.
fn skip_ws_and_comments(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("//").or_else(|| s.strip_prefix('\'')) {
            s = match rest.find('\n') {
                Some(nl) => &rest[nl + 1..],
                None => "",
            };
        } else {
            return s;
        }
    }
}

/// Split `Function [Name] (params) body` into `(params, body)`, honoring nested parentheses and
/// quoted string literals inside the parameter list.
fn split_function_header(src: &str) -> Option<(&str, &str)> {
    let s = skip_ws_and_comments(src);
    let bytes = s.as_bytes();
    if bytes.len() < 8 || !s[..8].eq_ignore_ascii_case("function") {
        return None;
    }
    if bytes.len() > 8 && is_ident_char(bytes[8]) {
        return None;
    }
    let mut rest = s[8..].trim_start();
    // Optional function identifier between `Function` and `(` (e.g. `Function Foo (x)`).
    if rest.as_bytes().first().is_some_and(|&b| is_ident_start(b)) {
        let ident_end = rest
            .bytes()
            .position(|b| !is_ident_char(b))
            .unwrap_or(rest.len());
        rest = rest[ident_end..].trim_start();
    }
    if !rest.starts_with('(') {
        return None;
    }
    let inner = &rest[1..];
    let close = find_matching_paren(inner)?;
    Some((&inner[..close], &inner[close + 1..]))
}

/// Find the byte index of the `)` matching an already-opened `(`, skipping nested `(...)` and
/// single-/double-quoted strings.
fn find_matching_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split a comma-separated parameter list at top-level commas (outside nested `(...)`, `[...]`, and
/// quoted strings).
fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == quote {
                        if i + 1 < bytes.len() && bytes[i + 1] == quote {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    parts.push(&s[start..]);
    parts
}

/// Parse one parameter declaration (Crystal or Basic syntax), including optional default value.
fn parse_param(
    raw: &str,
    syntax: Syntax,
    diags: &mut Vec<Diagnostic>,
) -> Option<CustomFunctionParam> {
    let (decl, default_src) = split_default_expr(raw);
    let mut optional = default_src.is_some();

    let default = default_src.map(|expr_src| {
        let (node, expr_diags) = parse(expr_src, syntax);
        diags.extend(expr_diags);
        node
    });

    // Tokenize the declaration half into bare words, ignoring `()` / `[]` array markers.
    let cleaned = decl.replace(['(', ')', '[', ']'], " ");
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();

    // Strip leading modifiers (`Optional`, `ByVal`, `ByRef`).
    while let Some(&first) = words.first() {
        if first.eq_ignore_ascii_case("optional") {
            optional = true;
            words.remove(0);
        } else if first.eq_ignore_ascii_case("byval") || first.eq_ignore_ascii_case("byref") {
            words.remove(0);
        } else {
            break;
        }
    }

    if words.is_empty() {
        return None;
    }

    // Basic syntax: `<name> As <Type> [Array|Range]`.
    if let Some(as_pos) = words.iter().position(|w| w.eq_ignore_ascii_case("as")) {
        let name = words.get(as_pos.checked_sub(1)?)?;
        return Some(CustomFunctionParam {
            name: name.to_lowercase(),
            optional,
            default,
        });
    }

    // Crystal syntax: `[<Type>Var [Array|Range]] <name>` — the identifier is the final word.
    let name = words.last()?;
    Some(CustomFunctionParam {
        name: name.to_lowercase(),
        optional,
        default,
    })
}

/// Split `decl := default` or `decl = default` at the first top-level assignment operator.
fn split_default_expr(s: &str) -> (&str, Option<&str>) {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' => {
                let quote = bytes[i];
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
            }
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && i + 1 < bytes.len() && bytes[i + 1] == b'=' => {
                return (s[..i].trim(), Some(s[i + 2..].trim()));
            }
            b'=' if depth == 0 => {
                return (s[..i].trim(), Some(s[i + 1..].trim()));
            }
            _ => {}
        }
        i += 1;
    }
    (s.trim(), None)
}

/// Strip a trailing `End Function` line from a Basic-syntax custom function body (if present).
fn strip_basic_end_function(body: &str) -> &str {
    let mut end = body.len();
    loop {
        let trimmed = body[..end].trim_end();
        let line_start = trimmed.rfind('\n').map_or(0, |p| p + 1);
        let line = trimmed[line_start..].trim();
        if line.starts_with('\'') || line.starts_with("//") {
            end = line_start;
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.len() == 2
            && words[0].eq_ignore_ascii_case("end")
            && words[1].eq_ignore_ascii_case("function")
        {
            return trimmed[..line_start].trim_end();
        }
        return trimmed;
    }
}

/// Whether `node` assigns to variable `target` (case-insensitive).
fn assigns_var(node: &Node, target: &str) -> bool {
    match &node.kind {
        NodeKind::Assign { name, .. } => name.eq_ignore_ascii_case(target),
        NodeKind::Seq(stmts) => stmts.iter().any(|s| assigns_var(s, target)),
        NodeKind::If {
            then, elifs, els, ..
        } => {
            assigns_var(then, target)
                || elifs.iter().any(|(_, b)| assigns_var(b, target))
                || els.as_deref().is_some_and(|e| assigns_var(e, target))
        }
        NodeKind::While { body, .. } | NodeKind::For { body, .. } => assigns_var(body, target),
        _ => false,
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{vm, EmptyContext, NullTreatment, Value};
    use std::collections::HashMap;

    #[test]
    fn parses_and_runs_crystal_custom_function() {
        let src = r#"
            // Combine two values with an optional separator
            Function (StringVar a, StringVar b, Optional StringVar sep := "-")
            a + sep + b
        "#;
        let (def, diags) = parse_custom_function("JoinPair", src, Syntax::Crystal);
        assert!(diags.is_empty(), "diags: {diags:?}");
        let def = def.expect("parsed");
        assert_eq!(def.params.len(), 3);
        assert_eq!(def.params[0].name, "a");
        assert!(!def.params[0].optional);
        assert_eq!(def.params[2].name, "sep");
        assert!(def.params[2].optional);
        assert!(def.params[2].default.is_some());

        let chunk = vm::compile(&def.body);
        let mut locals = HashMap::new();
        locals.insert("a".into(), Value::Str("FOO".into()));
        locals.insert("b".into(), Value::Str("BAR".into()));
        locals.insert("sep".into(), Value::Str("::".into()));
        let out = vm::run_with_locals(&chunk, &EmptyContext, NullTreatment::Exception, locals)
            .expect("eval");
        assert_eq!(out, Value::Str("FOO::BAR".into()));
    }

    #[test]
    fn parses_and_runs_basic_custom_function() {
        let src = r#"
            Function (x As Number, y As Number)
                Dim total As Number
                total = x * 10 + y
                CalcScore = total
            End Function
        "#;
        let (def, diags) = parse_custom_function("CalcScore", src, Syntax::Basic);
        assert!(diags.is_empty(), "diags: {diags:?}");
        let def = def.expect("parsed");
        assert_eq!(
            def.params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            vec!["x", "y"]
        );

        let chunk = vm::compile(&def.body);
        let mut locals = HashMap::new();
        locals.insert("x".into(), Value::Number(4.0));
        locals.insert("y".into(), Value::Number(2.0));
        let out = vm::run_with_locals(&chunk, &EmptyContext, NullTreatment::Exception, locals)
            .expect("eval");
        assert_eq!(out, Value::Number(42.0));
    }

    #[test]
    fn parses_crystal_array_parameter() {
        let src = "Function (NumberVar Array vals) Sum(vals)";
        let (def, diags) = parse_custom_function("SumAll", src, Syntax::Crystal);
        assert!(diags.is_empty(), "diags: {diags:?}");
        let def = def.expect("parsed");
        assert_eq!(def.params.len(), 1);
        assert_eq!(def.params[0].name, "vals");
    }
}
