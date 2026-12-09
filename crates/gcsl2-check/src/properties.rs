//! Properties: `property timeout(seconds: Int)`, and `#[timeout(30)]` put
//! on a declaration.
//!
//! A property's declaration is a definition, of [`DefForm::Property`],
//! declared, imported, exported and made private as a function is, and
//! checked as one whose body gives its parameters as an object: `property
//! timeout(seconds: Int)` is checked as `fn timeout(seconds: Int) {
//! { seconds = seconds } }` would be. It cannot take type parameters.
//!
//! Read by its name, it is not that function but the property itself, a
//! value of `Property<P>`: a `Value::Extern` the checker makes, marked as
//! the prelude's `Property` is, whose identity is the property's key,
//! `module:name`. `P` is what reading the property from a declaration
//! gives: the object its body gives, or `none` where it is not given, as
//! `{ seconds: Int }?`; for one declared `repeated`, a list of them. See
//! `docs/design/kinds.md`.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::NodeKind;
use gcsl2_runtime::{ExternValue, PropertyData, Value};
use gcsl2_syntax::ast::TypeParamList;

use crate::function::{DefForm, DefId};
use crate::ty::{FnTy, NamedTy, ObjectTy};
use crate::{Checker, SlotAt, Ty, Typed};

impl Checker<'_> {
    /// Reports `params`, a property's type parameters, which it cannot
    /// have.
    pub(crate) fn property_type_params(&mut self, params: &TypeParamList) {
        self.report(
            Diagnostic::error(
                "a property takes no type parameters",
                self.span(params.syntax()),
            )
            .with_note("what it holds is the object of its parameters, whose types are written"),
        );
    }

    /// The value of a property's body, being checked: the object of its
    /// parameters, as their bindings in it hold them.
    pub(crate) fn property_body(&mut self, span: Span) -> Typed {
        let params = self
            .callables
            .last()
            .expect("a property's body is being checked")
            .params
            .clone();
        let mut fields: Vec<(Arc<str>, Ty)> = Vec::with_capacity(params.len());
        let mut slots: Vec<Option<SlotAt>> = Vec::with_capacity(params.len());
        for (binding, _) in params {
            let info = &mut self.scopes.bindings[binding.0];
            info.read = true;
            fields.push((info.name.clone(), info.current.ty.clone()));
            slots.push(info.current.slot);
        }
        let ty = Ty::Object(Arc::new(ObjectTy::new(fields.clone())));
        let Some(slots) = slots.into_iter().collect::<Option<Vec<_>>>() else {
            return Typed { node: None, ty };
        };
        let named: Vec<(&str, SlotAt)> = fields
            .iter()
            .zip(slots)
            .map(|((name, _), slot)| (&**name, slot))
            .collect();
        let node = self.object_of(&named, span);
        Typed::new(node, ty)
    }

    /// The type of the value definition `id`'s name gives, its type being
    /// `ty`: a function's, or, for a property, `Property<P>`.
    pub(crate) fn def_value_ty(&self, id: DefId, ty: &Arc<FnTy>) -> Ty {
        if self.defs[id.0].form != DefForm::Property {
            return Ty::Function(ty.clone());
        }
        self.property_ty(id, ty)
    }

    /// `Property<P>` for property `id`, whose body's type is `ty`.
    fn property_ty(&self, id: DefId, ty: &FnTy) -> Ty {
        let Some(def) = self.prelude.property.clone() else {
            return Ty::Error;
        };
        let read = if self.property_repeated(id) {
            Ty::List(Arc::new(ty.result.clone()))
        } else {
            Ty::union([ty.result.clone(), Ty::None])
        };
        Ty::Named(Arc::new(NamedTy::new(def, vec![read])))
    }

    /// Whether property `id` is declared `repeated`, so that it can be put
    /// on a declaration more than once.
    pub(crate) fn property_repeated(&self, id: DefId) -> bool {
        self.def_syntax(id)
            .as_property()
            .is_some_and(|decl| decl.repeated_token().is_some())
    }

    /// Property `id`'s key: the name of the module that declares it, then
    /// its own, as `lib:timeout`; its name alone where no module does, as
    /// in a program of one file.
    pub(crate) fn property_key(&self, id: DefId) -> Arc<str> {
        let name = self.def_name(id);
        let module = self
            .modules
            .unit_of(self.defs[id.0].file())
            .and_then(|unit| self.modules.module_name(unit));
        match module {
            Some(module) => format!("{module}:{name}").into(),
            None => name,
        }
    }

    /// Property `id`, whose body's type is `ty`, read at `span`: the
    /// property itself, a value of `Property<P>`.
    pub(crate) fn property_value(&mut self, id: DefId, ty: &Arc<FnTy>, span: Span) -> Typed {
        let ty = self.property_ty(id, ty);
        let Ty::Named(named) = &ty else {
            return Typed::ERROR;
        };
        let mark = self.runtime_mark(named);
        let data = Arc::new(PropertyData::new(self.property_key(id)));
        let value = Value::Extern(ExternValue::new_checked_elsewhere(mark, data));
        let node = self.add(NodeKind::Const(value), span);
        Typed::new(node, ty)
    }
}
