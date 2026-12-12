//! Collection methods that run an ordered callback now and can leave
//! unordered work for later. Choosing an implementation after checking the
//! argument lets both paths use the usual inference, conversions and
//! callback state passing. In particular, even a fold can leave an earlier
//! result unused when its next step ignores the accumulator.

use std::sync::Arc;

use gcsl2_diagnostics::Span;
use gcsl2_runtime::ir::NodeId;

use super::{Checker, DefId, FnTy, SlotAt, StateArg, Ty};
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

    pub(super) fn ordered_argument(&self, given: &GivenArg) -> bool {
        let ty = match given {
            GivenArg::Value(ty) => ty,
            GivenArg::Param(id) => &self.scopes.bindings[id.0].current.ty,
            GivenArg::Nothing => return false,
        };
        ty.members()
            .iter()
            .any(|ty| matches!(ty.unfold(), Ty::Function(f) if f.ordered))
    }

    pub(super) fn ordered_implementation(
        &mut self,
        method: OrderedMethod,
        span: Span,
    ) -> Option<NodeId> {
        let id = self
            .scopes
            .scopes
            .iter()
            .find_map(|scope| {
                scope
                    .private
                    .values()
                    .find_map(|names| names.get(method.helper).copied())
            })
            .expect("the bundled method has its ordered implementation");
        let def = self.scopes.bindings[id.0]
            .def
            .expect("a private prelude function");
        self.def_ref(def, span).node
    }
}
