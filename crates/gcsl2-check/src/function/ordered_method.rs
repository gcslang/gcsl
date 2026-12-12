//! Collection methods that run an ordered callback now and can leave
//! unordered work for later. Choosing an implementation after checking the
//! argument lets both paths use the usual inference, conversions and
//! callback state passing. In particular, even a fold can leave an earlier
//! result unused when its next step ignores the accumulator.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};
use gcsl2_runtime::ir::NodeId;

use super::{
    Arg, BindingId, Checker, DefId, Expr, FnTy, Given, SlotAt, StateArg, Ty, quoted,
    unparenthesized,
};
use crate::failure::GivenArg;

#[derive(Clone, Copy)]
pub(crate) struct OrderedMethod {
    pub(super) receiver: SlotAt,
    helper: &'static str,
    pub(super) index: usize,
}

impl OrderedMethod {
    /// As a direct call, accept either kind of callback. Reading the
    /// method as a value still gives its declared type and implementation.
    pub(super) fn allow_ordered(self, function: &mut Arc<FnTy>) {
        let param = &mut Arc::make_mut(function).params[self.index];
        if let Ty::Function(f) = &mut param.ty {
            Arc::make_mut(f).ordered = true;
        } else if let Ty::Function(mut f) = param.ty.subtract(&Ty::None) {
            Arc::make_mut(&mut f).ordered = true;
            param.ty = Ty::union([Ty::Function(f), Ty::None]);
        }
    }

    /// A lazy method may retain the callback. Its ordered counterpart
    /// calls it in place and returns the final state with the result.
    pub(super) fn run_in_place(self, function: &mut Arc<FnTy>, states: &mut Vec<StateArg>) {
        let function = Arc::make_mut(function);
        let param = &mut function.params[self.index];
        if !param.ty.is_callback() {
            // first and last also take an explicit none. Optional values
            // have no callback state, so the helper itself is ordered.
            function.ordered = true;
        } else if param.escaping {
            param.escaping = false;
            states.push(StateArg::Unchanged);
        }
        if let Some(throws) = &mut function.throws
            && !throws.params.contains(&self.index)
        {
            Arc::make_mut(throws).params.push(self.index);
        }
    }
}

impl Checker<'_> {
    /// A lazy method normally retains its callback. An ordered callback
    /// instead runs in place, so a written lambda can carry state, and
    /// an ordered parameter can be passed on. Decide this before generic
    /// inference checks a lambda. Discard the extra state for an unordered
    /// lambda, rejecting changes that could never reach its caller.
    pub(super) fn provision_callback(
        &self,
        method: &mut OrderedMethod,
        function: &mut Arc<FnTy>,
        given: &Given,
    ) -> bool {
        let param = &mut Arc::make_mut(function).params[method.index];
        if param.call_only() {
            return false;
        }
        let inline = match given {
            Given::One(arg) => {
                let expr = match arg {
                    Arg::Named(arg) => arg.value(),
                    Arg::Positional(expr) => Some(expr.clone()),
                    Arg::Spread(_) => None,
                };
                match expr.as_ref().map(unparenthesized) {
                    Some(Expr::Lambda(_)) => true,
                    Some(Expr::Name(name)) => name
                        .text()
                        .and_then(|name| self.scopes.lookup(&name))
                        .is_some_and(|(id, _)| {
                            self.scopes.bindings[id.0].call_only.is_some()
                                && self.ordered_argument(&GivenArg::Param(id))
                        }),
                    _ => false,
                }
            }
            Given::Block(block) => block.params().is_some(),
            _ => false,
        };
        if !inline {
            return false;
        }
        if !param.ty.is_callback() {
            // A lambda or call-only parameter is never the explicit none
            // accepted by first and last. Give it a call-only slot.
            param.ty = param.ty.subtract(&Ty::None);
            method.helper = match method.helper {
                "firstInOrder" => "firstTestInOrder",
                "lastInOrder" => "lastTestInOrder",
                _ => unreachable!("only first and last take optional tests"),
            };
        }
        param.escaping = false;
        true
    }

    /// A lambda that calls a call-only parameter also captures its hidden
    /// state. Diagnose the source parameter instead of the generated name.
    pub(super) fn report_retained_parameter(
        &mut self,
        changed: &[(BindingId, Ty)],
        span: Span,
    ) -> bool {
        let Some(binding) = self
            .scopes
            .scopes
            .iter()
            .rev()
            .flat_map(|scope| &scope.params)
            .map(|(id, _)| &self.scopes.bindings[id.0])
            .find(|binding| {
                binding
                    .call_only
                    .is_some_and(|state| changed.iter().any(|(id, _)| *id == state))
            })
        else {
            return false;
        };
        let name = quoted(&binding.name);
        self.report(
            Diagnostic::error(
                format!("{name} can only be called by code that runs in place"),
                span,
            )
            .with_label(
                binding.name_span,
                format!("{name} is a call-only parameter"),
            )
            .with_note("this method can keep the lambda and call it after returning")
            .with_help(format!(
                "to let the lambda keep {name}, mark the parameter `escaping`"
            )),
        );
        true
    }

    pub(super) fn report_retained_changes(&mut self, changed: &[(BindingId, Ty)], span: Span) {
        for (id, _) in changed {
            let binding = &self.scopes.bindings[id.0];
            let name = quoted(&binding.name);
            self.report(
                Diagnostic::error(
                    format!("a function cannot change {name}, which is declared outside it"),
                    span,
                )
                .with_label(binding.name_span, format!("{name} is declared here"))
                .with_note(
                    "this method can keep an unordered callback and call it after returning",
                ),
            );
        }
    }

    pub(crate) fn offer_ordered_method(
        &mut self,
        span: Span,
        receiver: SlotAt,
        name: &str,
        candidates: impl IntoIterator<Item = DefId>,
    ) {
        let mut helper = match name {
            "map" => "mapInOrder",
            "filter" => "filterInOrder",
            "fold" => "foldInOrder",
            "reduce" => "reduceInOrder",
            "first" => "firstInOrder",
            "last" => "lastInOrder",
            "flatMap" => "flatMapInOrder",
            "takeWhile" => "takeWhileInOrder",
            "skipWhile" => "skipWhileInOrder",
            "unique" => "uniqueInOrder",
            "partition" => "partitionInOrder",
            "min" => "minInOrder",
            "max" => "maxInOrder",
            "sort" => "sortInOrder",
            "group" => "groupInOrder",
            "keyed" => "keyedInOrder",
            "mapValues" => "mapValuesInOrder",
            "mapKeys" => "mapKeysInOrder",
            _ => return,
        };
        // The name alone gives no guarantee about either the semantics
        // or the calling convention. Never bypass an override.
        let mut object_filter = None;
        for id in candidates {
            let file = self.defs[id.0].file;
            let object = self.bundled_library(file, "objects.gcsl");
            if name == "filter"
                && object_filter
                    .replace(object)
                    .is_some_and(|prior| prior != object)
            {
                return;
            }
            if !object
                && !self.bundled_joined(file)
                && (matches!(name, "min" | "max") || !self.bundled_prelude(file))
            {
                return;
            }
        }
        if object_filter == Some(true) {
            helper = "objectFilterInOrder";
        }
        let index = usize::from(name == "fold");
        self.ordered_methods.insert(
            span,
            OrderedMethod {
                receiver,
                helper,
                index,
            },
        );
    }

    pub(super) fn ordered_implementation(
        &mut self,
        method: OrderedMethod,
        span: Span,
    ) -> Option<NodeId> {
        let def = self.scopes.scopes.iter().find_map(|scope| {
            scope.private.iter().find_map(|(&file, names)| {
                let id = names.get(method.helper)?;
                if self.bundled_prelude(file)
                    || self.bundled_joined(file)
                    || self.bundled_library(file, "objects.gcsl")
                {
                    self.scopes.bindings[id.0].def
                } else {
                    None
                }
            })
        });
        let Some(def) = def else {
            self.report(Diagnostic::error(
                "the prelude has no ordered implementation of this method",
                span,
            ));
            return None;
        };
        self.def_ref(def, span).node
    }
}
