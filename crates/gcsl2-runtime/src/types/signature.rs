//! Preserve the exact spelling of a callable type, including parameter
//! names, default arguments and throws. A parameter inferred from a record
//! can share a subtree in several fields. Expanding all occurrences when
//! we build the type can cost exponentially more space than the program.

use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// A callable's written signature. Display streams the parts in order.
/// Borrowing the whole string joins them once, on demand.
#[derive(Clone)]
pub struct WrittenSignature(Spelling);

#[derive(Clone)]
enum Spelling {
    Text(Arc<str>),
    Shared(Arc<Parts>),
}

struct Parts {
    pieces: Vec<WrittenSignature>,
    text: OnceLock<String>,
}

impl WrittenSignature {
    /// Concatenate the pieces without copying their contents.
    pub fn join(mut pieces: Vec<Self>) -> Self {
        match pieces.len() {
            0 => "".into(),
            1 => pieces.pop().expect("one piece"),
            _ => Self(Spelling::Shared(Arc::new(Parts {
                pieces,
                text: OnceLock::new(),
            }))),
        }
    }
}

impl<T: Into<Arc<str>>> From<T> for WrittenSignature {
    fn from(text: T) -> Self {
        Self(Spelling::Text(text.into()))
    }
}

impl Deref for WrittenSignature {
    type Target = str;

    fn deref(&self) -> &str {
        match &self.0 {
            Spelling::Text(text) => text,
            Spelling::Shared(parts) => parts.text.get_or_init(|| self.to_string()),
        }
    }
}

impl fmt::Display for WrittenSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Spelling::Text(text) => f.write_str(text),
            Spelling::Shared(parts) => {
                for piece in &parts.pieces {
                    fmt::Display::fmt(piece, f)?;
                }
                Ok(())
            }
        }
    }
}

impl fmt::Debug for WrittenSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.deref(), f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    #[test]
    fn printing_a_shared_signature_does_not_require_a_flat_string() {
        let field = WrittenSignature::from("π: Float");
        let sig = WrittenSignature::join(vec![
            "(".into(),
            field.clone(),
            "): { ".into(),
            field,
            " }".into(),
        ]);
        let Spelling::Shared(parts) = &sig.0 else {
            unreachable!()
        };
        let mut out = String::new();
        write!(out, "{sig}").unwrap();
        assert_eq!(out, "(π: Float): { π: Float }");
        assert!(parts.text.get().is_none());
        let flat: &str = &sig;
        assert_eq!(flat, out);
        assert!(parts.text.get().is_some());
    }
}
