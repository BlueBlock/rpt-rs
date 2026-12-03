//! User Function Library (UFL) registry and [`EvalContext`] wrapper.
//!
//! Crystal Reports formulas can call external host functions (UFLs) such as barcode encoders,
//! custom formatters, or business-domain helpers. [`UflRegistry`] lets a Rust embedder register
//! named functions once (case-insensitively) and wrap any [`EvalContext`] in [`UflContext`] so
//! formulas can invoke them directly.
//!
//! [`UflRegistry::with_common_ufls`] ships a small set of pure-Rust, zero-dependency example UFLs
//! (`UflCode39`, `UflFormatPhone`, `UflSlugify`) that embedders can use directly or as a template.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::ast::VarScope;
use crate::eval::{EvalContext, EvalError, NumberSeparators, Value};
use crate::token::RefKind;

/// Signature of a registered User Function Library (UFL) callback.
pub type UflFn = Arc<dyn Fn(&[Value]) -> Result<Value, EvalError> + Send + Sync>;

/// A registry of named host functions (UFLs) callable from Crystal formulas.
#[derive(Clone, Default)]
pub struct UflRegistry {
    fns: BTreeMap<String, UflFn>,
}

impl fmt::Debug for UflRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UflRegistry")
            .field("names", &self.fns.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl UflRegistry {
    /// An empty registry with no functions registered.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a function under `name` (matched case-insensitively).
    pub fn register<F>(&mut self, name: impl AsRef<str>, func: F) -> &mut Self
    where
        F: Fn(&[Value]) -> Result<Value, EvalError> + Send + Sync + 'static,
    {
        self.fns
            .insert(name.as_ref().to_ascii_lowercase(), Arc::new(func));
        self
    }

    /// Names of all registered functions (lowercase), suitable for passing to
    /// [`crate::ValidationContext::with_functions`].
    pub fn names(&self) -> Vec<&str> {
        self.fns.keys().map(String::as_str).collect()
    }

    /// Invoke a registered function by lowercase `name`, or return `None` if unregistered.
    pub fn call(&self, name: &str, args: &[Value]) -> Option<Result<Value, EvalError>> {
        self.fns.get(name).map(|f| f(args))
    }

    /// A registry pre-populated with common pure-Rust example UFLs:
    /// - `UflCode39(text)` — wraps uppercase Code 39 text in `*...*` start/stop guards.
    /// - `UflFormatPhone(digits)` — formats 10-digit US numbers as `(AAA) BBB-CCCC`.
    /// - `UflSlugify(text)` — lowercase ASCII hyphen-separated slug.
    pub fn with_common_ufls() -> Self {
        let mut reg = Self::new();
        reg.register("UflCode39", ufl_code39)
            .register("UflFormatPhone", ufl_format_phone)
            .register("UflSlugify", ufl_slugify);
        reg
    }
}

/// An [`EvalContext`] adapter that dispatches unknown function calls to a [`UflRegistry`] before
/// falling back to the wrapped `inner` context.
#[derive(Debug)]
pub struct UflContext<'a, C: EvalContext + ?Sized> {
    inner: &'a C,
    registry: &'a UflRegistry,
}

impl<'a, C: EvalContext + ?Sized> UflContext<'a, C> {
    /// Wrap `inner` with `registry`.
    pub fn new(inner: &'a C, registry: &'a UflRegistry) -> Self {
        Self { inner, registry }
    }
}

impl<C: EvalContext + ?Sized> EvalContext for UflContext<'_, C> {
    fn resolve(&self, kind: RefKind, name: &str) -> Option<Value> {
        self.inner.resolve(kind, name)
    }

    fn call_function(&self, name: &str, args: &[Value]) -> Option<Result<Value, EvalError>> {
        self.registry
            .call(name, args)
            .or_else(|| self.inner.call_function(name, args))
    }

    fn null_default(&self, kind: RefKind, name: &str) -> Option<Value> {
        self.inner.null_default(kind, name)
    }

    fn special(&self, name: &str) -> Option<Value> {
        self.inner.special(name)
    }

    fn number_separators(&self) -> NumberSeparators {
        self.inner.number_separators()
    }

    fn var_get(&self, scope: VarScope, name: &str) -> Option<Value> {
        self.inner.var_get(scope, name)
    }

    fn var_set(&self, scope: VarScope, name: &str, value: Value) -> bool {
        self.inner.var_set(scope, name, value)
    }

    fn resolve_summary(&self, op: &str, field: &str, group: Option<&str>) -> Option<Value> {
        self.inner.resolve_summary(op, field, group)
    }

    fn group_name(&self, field: &str) -> Option<Value> {
        self.inner.group_name(field)
    }
}

fn ufl_code39(args: &[Value]) -> Result<Value, EvalError> {
    let [val] = args else {
        return Err(EvalError::Arity {
            name: "UflCode39".into(),
            expected: "1".into(),
            got: args.len(),
        });
    };
    match val {
        Value::Null => Ok(Value::Null),
        Value::Str(s) => {
            let body: String = s
                .trim_matches('*')
                .to_ascii_uppercase()
                .chars()
                .filter(|c| {
                    c.is_ascii_uppercase()
                        || c.is_ascii_digit()
                        || matches!(c, '-' | '.' | ' ' | '$' | '/' | '+' | '%')
                })
                .collect();
            Ok(Value::Str(format!("*{body}*")))
        }
        other => Err(EvalError::TypeMismatch {
            what: "string".into(),
            got: other.type_name().into(),
        }),
    }
}

fn ufl_format_phone(args: &[Value]) -> Result<Value, EvalError> {
    let [val] = args else {
        return Err(EvalError::Arity {
            name: "UflFormatPhone".into(),
            expected: "1".into(),
            got: args.len(),
        });
    };
    match val {
        Value::Null => Ok(Value::Null),
        Value::Str(s) => {
            let digits: String = s.chars().filter(char::is_ascii_digit).collect();
            if digits.len() == 10 {
                Ok(Value::Str(format!(
                    "({}) {}-{}",
                    &digits[0..3],
                    &digits[3..6],
                    &digits[6..10]
                )))
            } else {
                Ok(Value::Str(s.clone()))
            }
        }
        other => Err(EvalError::TypeMismatch {
            what: "string".into(),
            got: other.type_name().into(),
        }),
    }
}

fn ufl_slugify(args: &[Value]) -> Result<Value, EvalError> {
    let [val] = args else {
        return Err(EvalError::Arity {
            name: "UflSlugify".into(),
            expected: "1".into(),
            got: args.len(),
        });
    };
    match val {
        Value::Null => Ok(Value::Null),
        Value::Str(s) => {
            let mut out = String::new();
            let mut prev_dash = true;
            for ch in s.chars() {
                if ch.is_ascii_alphanumeric() {
                    out.push(ch.to_ascii_lowercase());
                    prev_dash = false;
                } else if !prev_dash {
                    out.push('-');
                    prev_dash = true;
                }
            }
            if out.ends_with('-') {
                out.pop();
            }
            Ok(Value::Str(out))
        }
        other => Err(EvalError::TypeMismatch {
            what: "string".into(),
            got: other.type_name().into(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::{eval, EmptyContext};
    use crate::parse;
    use crate::token::Syntax;

    #[test]
    fn common_ufls_evaluate_through_ufl_context() {
        let reg = UflRegistry::with_common_ufls();
        let ctx = UflContext::new(&EmptyContext, &reg);

        let (ast, diags) = parse(r#"UflCode39("inv-1042")"#, Syntax::Crystal);
        assert!(diags.is_empty());
        assert_eq!(eval(&ast, &ctx).unwrap(), Value::Str("*INV-1042*".into()));

        let (ast, diags) = parse(r#"UflFormatPhone("555-867-5309")"#, Syntax::Crystal);
        assert!(diags.is_empty());
        assert_eq!(
            eval(&ast, &ctx).unwrap(),
            Value::Str("(555) 867-5309".into())
        );

        let (ast, diags) = parse(r#"UflSlugify("Q4 Revenue & Margin!")"#, Syntax::Crystal);
        assert!(diags.is_empty());
        assert_eq!(
            eval(&ast, &ctx).unwrap(),
            Value::Str("q4-revenue-margin".into())
        );
    }

    #[test]
    fn custom_registered_ufl_overrides_and_propagates_errors() {
        let mut reg = UflRegistry::new();
        reg.register("DoubleIt", |args| match args {
            [Value::Number(n)] => Ok(Value::Number(n * 2.0)),
            _ => Err(EvalError::Arity {
                name: "DoubleIt".into(),
                expected: "1".into(),
                got: args.len(),
            }),
        });
        let ctx = UflContext::new(&EmptyContext, &reg);
        let (ast, diags) = parse("DoubleIt(21)", Syntax::Crystal);
        assert!(diags.is_empty());
        assert_eq!(eval(&ast, &ctx).unwrap(), Value::Number(42.0));
        assert_eq!(reg.names(), vec!["doubleit"]);
    }
}
