//! Object types as written, including the boundary at each spread.
//! A field can replace what a spread provided. Within a run of explicit
//! fields, duplicates are diagnosed at the later field.

use std::collections::HashSet;
use std::sync::Arc;

use gcsl2_diagnostics::Diagnostic;
use gcsl2_syntax::ast::{
    ObjectType, ObjectTypeField, ObjectTypeItem, ObjectTypeRest, ObjectTypeSpread,
};

use crate::expr::quoted;
use crate::facts::SymbolKey;
use crate::ty::{Literal, ObjectTy, Origins, spread_into};
use crate::{Checker, Ty};

/// The entries since the last spread, in their original order.
#[derive(Default)]
struct Fields {
    named: Vec<(Arc<str>, Ty)>,
    keyed: Vec<(Ty, Ty)>,
    rests: Vec<(Ty, Ty)>,
    index: Option<Box<Index>>,
}

/// Short records use a linear search. On a wide record, build an index
/// just once. A literal string inside brackets names an ordinary field.
#[derive(Default)]
struct Index {
    required: HashSet<Arc<str>>,
    optional: HashSet<Arc<str>>,
    other: HashSet<Option<Literal>>,
}

fn literal_key(key: &Ty) -> Option<Literal> {
    match key {
        Ty::Literal(literal) => Some(literal.clone()),
        Ty::None => None,
        _ => unreachable!("a required key is a literal or none"),
    }
}

impl Fields {
    fn index(&mut self) -> Option<&mut Index> {
        if self.named.len() + self.keyed.len() + self.rests.len() < 16 {
            return None;
        }
        Some(self.index.get_or_insert_with(|| {
            Box::new(Index {
                required: self.named.iter().map(|(name, _)| name.clone()).collect(),
                optional: self
                    .rests
                    .iter()
                    .filter_map(|(key, _)| match key {
                        Ty::Literal(Literal::String(name)) => Some(name.clone()),
                        _ => None,
                    })
                    .collect(),
                other: self.keyed.iter().map(|(key, _)| literal_key(key)).collect(),
            })
        }))
    }

    /// A named declaration checks for a preceding optional field too.
    /// Required keys in brackets only conflict with other required keys.
    fn contains_name(&mut self, name: &str, include_optional: bool) -> bool {
        if let Some(index) = self.index() {
            return index.required.contains(name)
                || (include_optional && index.optional.contains(name));
        }
        self.named.iter().any(|(listed, _)| &**listed == name)
            || (include_optional && self.rests.iter().any(|(key, _)| {
                matches!(key, Ty::Literal(Literal::String(listed)) if &**listed == name)
            }))
    }

    fn named(&mut self, name: Arc<str>, ty: Ty) {
        if let Some(index) = &mut self.index {
            index.required.insert(name.clone());
        }
        self.named.push((name, ty));
    }

    fn rest(&mut self, key: Ty, ty: Ty) {
        if let Some(index) = &mut self.index
            && let Ty::Literal(Literal::String(name)) = &key
        {
            index.optional.insert(name.clone());
        }
        self.rests.push((key, ty));
    }

    fn keyed(&mut self, key: &Ty, value: &Ty) -> bool {
        if let Ty::Literal(Literal::String(name)) = key {
            if self.contains_name(name, false) {
                return false;
            }
            self.named(name.clone(), value.clone());
        } else {
            let fresh = match self.index() {
                Some(index) => index.other.insert(literal_key(key)),
                None => !self.keyed.iter().any(|(listed, _)| listed == key),
            };
            if !fresh {
                return false;
            }
            self.keyed.push((key.clone(), value.clone()));
        }
        true
    }

    fn finish(self, origins: Option<Origins>) -> Ty {
        Ty::Object(Arc::new(
            ObjectTy::keyed(Vec::new(), self.named, self.keyed, self.rests).with_origins(origins),
        ))
    }
}

impl Checker<'_> {
    pub(super) fn object_type(&mut self, object: &ObjectType, report: bool) -> Option<Ty> {
        let mut fields = Fields::default();
        let mut written = Vec::new();
        let mut ok = true;
        let mut spread = Ty::empty_object();
        for item in object.items() {
            let result = match item {
                ObjectTypeItem::Field(field) => {
                    self.named_type_field(&mut fields, &mut written, field, report)
                }
                ObjectTypeItem::Rest(rest) => self.keyed_type_fields(&mut fields, rest, report),
                ObjectTypeItem::Spread(item) => {
                    self.type_spread(&mut spread, &mut fields, item, report)
                }
            };
            ok &= result.is_some();
        }
        let origins = self.recorder.is_some().then(|| written.into());
        ok.then(|| spread_into(&spread, &fields.finish(origins)))
    }

    fn named_type_field(
        &mut self,
        fields: &mut Fields,
        written: &mut Vec<(Arc<str>, Arc<[SymbolKey]>)>,
        field: ObjectTypeField,
        report: bool,
    ) -> Option<()> {
        let name = field.name()?;
        let text: Arc<str> = name.text()?.into();
        let ty = self.type_expr(&field.ty()?, report)?;
        if fields.contains_name(&text, true) {
            if report {
                self.report(Diagnostic::error(
                    format!("this type lists the field {} twice", quoted(&text)),
                    self.span(name.syntax()),
                ));
            }
            return None;
        }
        if self.recorder.is_some() {
            let span = self.span(name.syntax());
            let key = self.note_written_field(span, &text, &ty);
            written.push((text.clone(), Arc::from([key])));
        }
        if field.is_optional() {
            fields.rest(Ty::Literal(Literal::String(text)), ty);
        } else {
            fields.named(text, ty);
        }
        Some(())
    }

    fn keyed_type_fields(
        &mut self,
        fields: &mut Fields,
        rest: ObjectTypeRest,
        report: bool,
    ) -> Option<()> {
        let (key_expr, value_expr) = (rest.key()?, rest.ty()?);
        // Check both expressions even if the key is invalid.
        let key = self.type_expr(&key_expr, report);
        let value = self.type_expr(&value_expr, report);
        let (key, value) = (key?, value?);
        let members = key.members();
        for member in members.iter() {
            if let Ty::Var(var) = member {
                var.set_keyed();
            }
        }
        if key != Ty::Any
            && let Some(member) = crate::keys::not_a_key(&key)
        {
            if report {
                self.report(Diagnostic::error(
                    format!(
                        "a key is a value that can be compared, not {}",
                        member.with_article()
                    ),
                    self.span(key_expr.syntax()),
                ));
            }
            return None;
        }
        // A required union of literals lists every one of those keys.
        // An optional key or a broader type describes other fields.
        if rest.is_optional()
            || members.is_empty()
            || !members
                .iter()
                .all(|member| matches!(member, Ty::Literal(_) | Ty::None))
        {
            drop(members);
            fields.rest(key, value);
            return Some(());
        }
        let mut ok = true;
        for member in members.iter() {
            if !fields.keyed(member, &value) {
                if report {
                    let shown = match member {
                        Ty::Literal(Literal::String(name)) => quoted(name),
                        other => format!("`[{other}]`"),
                    };
                    self.report(Diagnostic::error(
                        format!("this type lists the field {shown} twice"),
                        self.span(key_expr.syntax()),
                    ));
                }
                ok = false;
            }
        }
        ok.then_some(())
    }

    fn type_spread(
        &mut self,
        spread: &mut Ty,
        fields: &mut Fields,
        item: ObjectTypeSpread,
        report: bool,
    ) -> Option<()> {
        let written = item.ty()?;
        let ty = self.type_expr(&written, report)?;
        let given = match ty.unfold() {
            Ty::Var(var) => {
                var.set_spread();
                Ty::Object(Arc::new(ObjectTy::spreading(vec![ty.clone()], Vec::new())))
            }
            _ => ty.clone(),
        };
        let base = spread_into(spread, &std::mem::take(fields).finish(None));
        *spread = spread_into(&base, &given);
        if *spread == Ty::Error || !spread.is_object() {
            if report && ty != Ty::Error {
                self.report(Diagnostic::error(
                    format!("`...` in an object type takes an object type or a type parameter, not `{ty}`"),
                    self.span(written.syntax()),
                ));
            }
            *spread = Ty::empty_object();
            return None;
        }
        Some(())
    }
}
