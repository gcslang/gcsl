//! Checking a host's replacement against the bundled module it stands for.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};

use crate::module::UnitId;
use crate::named::TypeBinding;
use crate::traits::ImplKind;
use crate::ty::{DeclId, DefKind, FnTy, Role, TypeDef, TypeVar};
use crate::{Checker, Ty};

impl Checker<'_> {
    pub(crate) fn check_standard_replacements(&mut self) {
        for (standard, replacement) in self.modules.standard_replacements.clone() {
            self.check_unit(standard);
            self.check_unit(replacement);
            self.check_standard_replacement(standard, replacement);
        }
    }

    fn check_standard_replacement(&mut self, standard: UnitId, replacement: UnitId) {
        let expected = self.replacement_types(standard);
        let actual = self.replacement_types(replacement);
        let types = Correspondence(
            expected
                .iter()
                .filter_map(|(name, def)| Some((def.id().clone(), actual.get(name)?.id().clone())))
                .collect(),
        );

        for (name, def) in expected {
            let Some(given) = actual.get(&name) else {
                self.replacement_problem(replacement, None, declaration(&def), &name);
                continue;
            };
            let vars = types.with_vars(&def.params, &given.params);
            let fits = self.sealed.get(def.id()).is_some() == self.sealed.get(given.id()).is_some()
                && vars.is_some_and(|vars| match (&def.kind, &given.kind) {
                    (DefKind::Trait, DefKind::Trait) => self.replacement_trait(&vars, &def, given),
                    (DefKind::Extern, DefKind::Extern) => true,
                    (DefKind::Alias, DefKind::Alias) | (DefKind::Distinct, DefKind::Distinct) => {
                        vars.ty(&def.target(), &given.target())
                    }
                    (DefKind::Enum { implicit: a }, DefKind::Enum { implicit: b }) => {
                        a == b && vars.ty(&def.target(), &given.target())
                    }
                    (
                        DefKind::Member {
                            family: a,
                            implicit: ai,
                        },
                        DefKind::Member {
                            family: b,
                            implicit: bi,
                        },
                    ) => {
                        ai == bi
                            && vars.declaration(a.id(), b.id())
                            && vars.ty(&def.target(), &given.target())
                    }
                    _ => false,
                });
            if !fits {
                self.replacement_problem(
                    replacement,
                    Some(declaration(given)),
                    declaration(&def),
                    &name,
                );
            }
        }

        let fields: BTreeMap<_, _> = self.units[standard.index()]
            .public
            .iter()
            .map(|(name, span)| (name.clone(), *span))
            .collect();
        for (name, at) in fields {
            let Some(binding) = self.unit_binding(standard, &name, false) else {
                continue;
            };
            let given = self
                .unit_binding(replacement, &name, false)
                .filter(|_| self.units[replacement.index()].public.contains_key(&name))
                .map(|binding| &self.scopes.bindings[binding.0]);
            let expected = &self.scopes.bindings[binding.0];
            if expected.ty_binding.is_some()
                && expected.def.is_none()
                && expected.attached.is_none()
            {
                continue;
            }
            let fits = given.is_some_and(|given| {
                match (
                    expected.def.or(expected.attached),
                    given.def.or(given.attached),
                ) {
                    (Some(a), Some(b)) => self.replacement_fn(&types, a, b),
                    (None, None) => {
                        given.ty_binding.is_none() && types.ty(&expected.declared, &given.declared)
                    }
                    _ => false,
                }
            });
            if !fits {
                self.replacement_problem(
                    replacement,
                    given.map(|given| given.name_span),
                    at,
                    &name,
                );
            }
        }

        let mut problems = Vec::new();
        for expected in self
            .impls
            .iter()
            .filter(|imp| imp.unit == Some(standard) && imp.kind == ImplKind::Written)
        {
            let corresponding = self
                .impls
                .iter()
                .filter_map(|given| {
                    if given.unit != Some(replacement)
                        || given.kind != ImplKind::Written
                        || given.broken
                    {
                        return None;
                    }
                    let vars = types.with_vars(&expected.vars, &given.vars)?;
                    let same_trait = match (&expected.trait_def, &given.trait_def) {
                        (Some(a), Some(b)) => vars.declaration(a.id(), b.id()),
                        (None, None) => true,
                        _ => false,
                    };
                    (same_trait && vars.ty(&expected.ty, &given.ty)).then_some((given, vars))
                })
                .collect::<Vec<_>>();
            for method in &expected.methods {
                let found = corresponding.iter().find_map(|(imp, vars)| {
                    let given = imp.methods.iter().find(|given| {
                        given.name == method.name && given.is_static == method.is_static
                    })?;
                    let vars = vars.with_vars(
                        std::slice::from_ref(&expected.this),
                        std::slice::from_ref(&imp.this),
                    )?;
                    let fits = self.replacement_fn(&vars, method.source, given.source);
                    Some((given.span, fits))
                });
                if !found.is_some_and(|(_, fits)| fits) {
                    problems.push((
                        found.map(|(span, _)| span),
                        method.span,
                        format!("{}.{}", expected.ty, method.name),
                    ));
                }
            }
        }
        for (given, expected, name) in problems {
            self.replacement_problem(replacement, given, expected, &name);
        }
    }

    fn replacement_types(&self, unit: UnitId) -> BTreeMap<Arc<str>, Arc<TypeDef>> {
        (0..self.scopes.bindings.len())
            .filter_map(|index| {
                let binding = &self.scopes.bindings[index];
                let Some(TypeBinding::Decl(def)) = &binding.ty_binding else {
                    return None;
                };
                (self.type_units.get(def.id()) == Some(&unit)
                    && self
                        .unit_scope(unit)
                        .names
                        .get(&binding.name)
                        .is_some_and(|id| id.0 == index))
                .then(|| (def.name.clone(), def.clone()))
            })
            .collect()
    }

    fn replacement_trait(&self, types: &Correspondence, a: &TypeDef, b: &TypeDef) -> bool {
        let (Some(a), Some(b)) = (self.traits.get(a.id()), self.traits.get(b.id())) else {
            return false;
        };
        let Some(member_types) =
            types.with_vars(std::slice::from_ref(&a.this), std::slice::from_ref(&b.this))
        else {
            return false;
        };
        a.members.iter().all(|member| {
            b.members.iter().any(|given| {
                member.name == given.name
                    && (member.default.is_none() || given.default.is_some())
                    // A member is a requirement on implementations as well
                    // as a promise to callers, so it must stay the same:
                    // one that became unordered refuses ordered methods.
                    && member
                        .ty
                        .as_ref()
                        .zip(given.ty.as_ref())
                        .is_some_and(|(a, b)| {
                            member_types.function(a, b) && member_types.reversed().function(b, a)
                        })
            })
        }) && b.members.iter().all(|given| {
            given.default.is_some() || a.members.iter().any(|member| member.name == given.name)
        })
    }

    fn replacement_fn(
        &self,
        types: &Correspondence,
        a: crate::function::DefId,
        b: crate::function::DefId,
    ) -> bool {
        self.defs[a.0]
            .checked_type()
            .zip(self.defs[b.0].checked_type())
            .is_some_and(|(a, b)| types.function(&a, &b))
    }

    fn replacement_problem(
        &mut self,
        replacement: UnitId,
        actual: Option<Span>,
        expected: Span,
        name: &str,
    ) {
        let module = self
            .modules
            .module_name(replacement)
            .unwrap_or(&self.modules.unit(replacement).name);
        let message = if actual.is_some() {
            "changes"
        } else {
            "is missing"
        };
        self.report(
            Diagnostic::error(
                format!("the host's replacement for `{module}` {message} `{name}`"),
                actual.unwrap_or_else(|| self.unit_span(replacement)),
            )
            .with_label(expected, "the standard declaration is here"),
        );
    }
}

fn declaration(def: &TypeDef) -> Span {
    let DeclId::At(span, Role::Type) = def.id() else {
        unreachable!("a module type is declared in source")
    };
    *span
}

/// The two modules declare the same nominal types at different places.
/// Match those declarations and corresponding parameters when comparing types.
#[derive(Clone)]
struct Correspondence(HashMap<DeclId, DeclId>);

impl Correspondence {
    fn declaration(&self, a: &DeclId, b: &DeclId) -> bool {
        self.0.get(a).unwrap_or(a) == b
    }

    fn with_vars(&self, a: &[Arc<TypeVar>], b: &[Arc<TypeVar>]) -> Option<Self> {
        if a.len() != b.len() {
            return None;
        }
        let mut types = self.clone();
        types.0.extend(
            a.iter()
                .zip(b)
                .map(|(a, b)| (a.id().clone(), b.id().clone())),
        );
        a.iter()
            .zip(b)
            .all(|(a, b)| types.ty(&a.bound(), &b.bound()))
            .then_some(types)
    }

    fn function(&self, a: &FnTy, b: &FnTy) -> bool {
        let Some(types) = self.with_vars(&a.type_params, &b.type_params) else {
            return false;
        };
        // Ordered stays ordered and unordered unordered: an unordered call
        // of `{}` written as a statement is never used, and an ordered one
        // runs where it is written (Jack's decision 7 on the review).
        a.ordered == b.ordered
            && a.params.len() == b.params.len()
            && a.params.iter().zip(&b.params).all(|(a, b)| {
                a.name == b.name
                    && a.default == b.default
                    && a.rest == b.rest
                    && a.escaping == b.escaping
                    && types.ty(&a.ty, &b.ty)
            })
            && types.ty(&a.result, &b.result)
            && a.throws.as_ref().is_none_or(|a| {
                b.throws.as_ref().is_some_and(|b| {
                    b.params.iter().all(|param| a.params.contains(param))
                        && b.errors.members().iter().all(|given| {
                            a.errors
                                .members()
                                .iter()
                                .any(|expected| types.ty(expected, given))
                                || matches!(given, Ty::Never)
                        })
                })
            })
    }

    fn ty(&self, a: &Ty, b: &Ty) -> bool {
        match (a, b) {
            (Ty::Named(a), Ty::Named(b)) if self.declaration(a.def.id(), b.def.id()) => {
                self.sequence(&a.args, &b.args)
            }
            (Ty::Named(a), b) if matches!(a.def.kind, DefKind::Alias) && !a.def.is_recursive() => {
                self.ty(a.payload(), b)
            }
            (a, Ty::Named(b)) if matches!(b.def.kind, DefKind::Alias) && !b.def.is_recursive() => {
                self.ty(a, b.payload())
            }
            (Ty::Var(a), Ty::Var(b)) => self.declaration(a.id(), b.id()),
            (Ty::Function(a), Ty::Function(b)) => {
                self.function(a, b) && self.reversed().function(b, a)
            }
            (Ty::List(a), Ty::List(b))
            | (Ty::Type(a), Ty::Type(b))
            | (Ty::Exact(a), Ty::Exact(b)) => self.ty(a, b),
            (Ty::Tuple(a), Ty::Tuple(b)) => self.sequence(a, b),
            (Ty::Union(a), Ty::Union(b)) => {
                a.len() == b.len() && a.iter().all(|a| b.iter().any(|b| self.ty(a, b)))
            }
            (Ty::Object(a), Ty::Object(b)) => {
                a.fields().len() == b.fields().len()
                    && a.fields()
                        .iter()
                        .all(|(name, a)| b.field(name).is_some_and(|(_, b)| self.ty(a, b)))
                    && self.sequence(a.spreads(), b.spreads())
                    && self.pairs(a.keyed_fields(), b.keyed_fields())
                    && self.pairs(a.rests(), b.rests())
            }
            _ => a == b,
        }
    }

    fn reversed(&self) -> Self {
        Self(self.0.iter().map(|(a, b)| (b.clone(), a.clone())).collect())
    }

    fn sequence(&self, a: &[Ty], b: &[Ty]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| self.ty(a, b))
    }

    fn pairs(&self, a: &[(Ty, Ty)], b: &[(Ty, Ty)]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|((ak, av), (bk, bv))| self.ty(ak, bk) && self.ty(av, bv))
    }
}
