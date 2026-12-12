//! Write a type for a diagnostic, editor, or runtime signature.

use std::collections::HashMap;
use std::fmt;

use gcsl2_runtime::types::WrittenSignature;
use gcsl2_syntax::name;

use super::{Branch, FnTy, Literal, ObjectTy, Ty};

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::for_display(f).ty(self)
    }
}

impl fmt::Display for FnTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Printer::for_display(f).function(self)
    }
}

impl FnTy {
    /// Keep the written part of runtime types independent of the editor's
    /// presentation limits and of an object's hidden definitions.
    pub(crate) fn runtime_signature(&self) -> WrittenSignature {
        let mut text = Signature::default();
        Printer {
            out: &mut text,
            remaining: None,
        }
        .function(self)
        .expect("writing to a String");
        text.finish()
    }
}

trait Output: fmt::Write {
    fn shared(&mut self, _ty: &Ty) -> Result<bool, fmt::Error> {
        Ok(false)
    }
}

impl Output for fmt::Formatter<'_> {}

/// Most signatures fit in one string. Only separate out a repeated
/// branch once the signature is large enough to benefit from sharing.
#[derive(Default)]
struct Signature {
    text: String,
    pieces: Vec<WrittenSignature>,
    visits: usize,
    done: HashMap<Branch, (Ty, WrittenSignature)>,
}

impl Signature {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.pieces.push(std::mem::take(&mut self.text).into());
        }
    }

    fn finish(mut self) -> WrittenSignature {
        if self.pieces.is_empty() {
            return self.text.into();
        }
        self.flush();
        WrittenSignature::join(self.pieces)
    }
}

impl fmt::Write for Signature {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.text.push_str(text);
        Ok(())
    }
}

impl Output for Signature {
    fn shared(&mut self, ty: &Ty) -> Result<bool, fmt::Error> {
        self.visits += 1;
        if self.visits <= 32 {
            return Ok(false);
        }
        let Some(key) = Branch::of(ty) else {
            return Ok(false);
        };
        self.flush();
        if let Some((_, piece)) = self.done.get(&key) {
            self.pieces.push(piece.clone());
            return Ok(true);
        }
        let outer = std::mem::take(&mut self.pieces);
        Printer {
            out: self,
            remaining: None,
        }
        .inline(ty)?;
        self.flush();
        let piece = WrittenSignature::join(std::mem::replace(&mut self.pieces, outer));
        self.done.insert(key, (ty.clone(), piece.clone()));
        self.pieces.push(piece);
        Ok(true)
    }
}

struct Printer<'a> {
    out: &'a mut dyn Output,
    remaining: Option<usize>,
}

impl<'a> Printer<'a> {
    fn for_display(out: &'a mut dyn Output) -> Self {
        Self {
            out,
            remaining: Some(512),
        }
    }

    /// The same type can occur on exponentially many paths. Charge for
    /// expanding a compound type before following its children, so a
    /// diagnostic or hover never has to construct the expanded tree.
    /// Scalars, including the alternatives of a literal union, are free.
    fn ty(&mut self, ty: &Ty) -> fmt::Result {
        if self.remaining.is_none() && self.out.shared(ty)? {
            return Ok(());
        }
        self.inline(ty)
    }

    fn inline(&mut self, ty: &Ty) -> fmt::Result {
        let compound = match ty {
            Ty::List(_)
            | Ty::Tuple(_)
            | Ty::Function(_)
            | Ty::Type(_)
            | Ty::Exact(_)
            | Ty::Union(_)
            | Ty::Object(_) => true,
            Ty::Named(named) => !named.args.is_empty(),
            _ => false,
        };
        if compound && let Some(left) = &mut self.remaining {
            if *left == 0 {
                return self.out.write_str("…");
            }
            *left -= 1;
        }
        let out = &mut self.out;
        match ty {
            Ty::Int => out.write_str("Int"),
            Ty::Float => out.write_str("Float"),
            Ty::Bool => out.write_str("Bool"),
            Ty::String => out.write_str("String"),
            Ty::None => out.write_str("None"),
            Ty::Literal(literal) => write!(out, "{}", literal.value()),
            Ty::Callable => out.write_str("Callable"),
            Ty::Lambda(lambda) => out.write_str(&lambda.shown),
            Ty::Any => out.write_str("Any"),
            Ty::Named(named) if named.args.is_empty() => {
                out.write_str(&crate::named::shown_name(&named.def.name))
            }
            Ty::Var(var) => out.write_str(&name::display(&var.name)),
            Ty::Type(inner) if **inner == Ty::Any => out.write_str("Type"),
            Ty::Range => out.write_str("Range"),
            Ty::Bytes => out.write_str("Bytes"),
            Ty::Never => out.write_str("Never"),
            Ty::Error => out.write_str("{error}"),
            Ty::List(element) => self.enclosed("List<", element, ">"),
            Ty::Tuple(items) => self.sequence("[", items, "]"),
            Ty::Function(function) => self.function(function),
            Ty::Named(named) => {
                self.out
                    .write_str(&crate::named::shown_name(&named.def.name))?;
                self.sequence("<", &named.args, ">")
            }
            Ty::Type(inner) => self.enclosed("Type<", inner, ">"),
            Ty::Exact(inner) => self.enclosed("typeof ", inner, ""),
            Ty::Union(members) => {
                for (index, member) in members.iter().enumerate() {
                    if index > 0 {
                        self.out.write_str(" | ")?;
                    }
                    // A callable's result runs to the end of the type.
                    match member {
                        Ty::Function(_) | Ty::Lambda(_) => self.enclosed("(", member, ")")?,
                        _ => self.ty(member)?,
                    }
                }
                Ok(())
            }
            Ty::Object(object) => self.object(object),
        }
    }

    fn enclosed(&mut self, start: &str, ty: &Ty, end: &str) -> fmt::Result {
        self.out.write_str(start)?;
        self.ty(ty)?;
        self.out.write_str(end)
    }

    fn sequence(&mut self, start: &str, items: &[Ty], end: &str) -> fmt::Result {
        self.out.write_str(start)?;
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.out.write_str(", ")?;
            }
            self.ty(item)?;
        }
        self.out.write_str(end)
    }

    fn object(&mut self, object: &ObjectTy) -> fmt::Result {
        self.out.write_str("{")?;
        let mut first = true;
        let mut separate = |out: &mut dyn fmt::Write| {
            let sep = if first { " " } else { "; " };
            first = false;
            out.write_str(sep)
        };
        for spread in &object.spreads {
            separate(self.out)?;
            self.enclosed("...", spread, "")?;
        }
        for (field, ty) in &object.fields {
            separate(self.out)?;
            write!(self.out, "{}: ", name::display(field))?;
            self.ty(ty)?;
        }
        for (key, ty) in &object.keyed {
            separate(self.out)?;
            self.enclosed("[", key, "]: ")?;
            self.ty(ty)?;
        }
        for (key, ty) in &object.rests {
            // A rest with literal keys is a list of optional fields.
            let keys = key.members();
            if !keys.is_empty()
                && keys
                    .iter()
                    .all(|item| matches!(item, Ty::Literal(_) | Ty::None))
            {
                for literal in keys.iter() {
                    separate(self.out)?;
                    match literal {
                        Ty::Literal(Literal::String(name))
                            if !name.is_empty() && !name.contains(['`', '\n', '\r']) =>
                        {
                            write!(self.out, "{}?: ", name::display(name))?;
                        }
                        other => self.enclosed("[", other, "]?: ")?,
                    }
                    self.ty(ty)?;
                }
            } else {
                separate(self.out)?;
                self.enclosed("[", key, "]: ")?;
                self.ty(ty)?;
            }
        }
        if self.remaining.is_some() {
            for (key, ty) in object.definitions() {
                separate(self.out)?;
                write!(self.out, "{key}: ")?;
                self.ty(ty)?;
            }
        }
        self.out.write_str(if first { "}" } else { " }" })
    }

    fn function(&mut self, function: &FnTy) -> fmt::Result {
        if function.is_written_thunk() {
            return self.enclosed("Thunk<", &function.result, ">");
        }
        if !function.type_params.is_empty() {
            self.out.write_str("<")?;
            for (index, param) in function.type_params.iter().enumerate() {
                if index > 0 {
                    self.out.write_str(", ")?;
                }
                self.out.write_str(&name::display(&param.name))?;
                if param.bound() != Ty::Any {
                    self.enclosed(": ", &param.bound(), "")?;
                }
            }
            self.out.write_str(">")?;
        }
        self.out.write_str("(")?;
        for (index, param) in function.params.iter().enumerate() {
            if index > 0 {
                self.out.write_str(", ")?;
            }
            if param.escaping {
                self.out.write_str("escaping ")?;
            }
            if param.rest {
                self.out.write_str("...")?;
            }
            if let Some(name) = &param.name {
                write!(self.out, "{}: ", name::display(name))?;
            }
            self.ty(&param.ty)?;
            if param.default {
                self.out.write_str(" = …")?;
            }
        }
        self.out
            .write_str(if function.ordered { ") -> " } else { "): " })?;
        self.ty(&function.result)?;
        if let Some(throws) = &function.throws
            && throws.errors != Ty::Never
        {
            self.enclosed(" throws ", &throws.errors, "")?;
        }
        Ok(())
    }
}
