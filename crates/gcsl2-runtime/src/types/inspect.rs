//! A generic trait's arguments select the same receivers as in the checker.
//! Keep the usual stack of assumed pairs while specializing each generic
//! trait use, since a receiver can refer back to its trait.

use std::collections::HashMap;

use super::{Branch, Fitting, InspectedImpl, Program, RtNamed, RtType, TestedAliases, TypeDefKind};

impl Program {
    /// Follow aliases, stopping at a trait. A trait's implementation types
    /// form a union for fitting but are not fields of the trait itself.
    pub(crate) fn inspected_base(&self, ty: &RtType) -> RtType {
        let mut ty = ty.clone();
        while let RtType::Named(named) = &ty
            && matches!(self.type_def(named.def).kind, TypeDefKind::Alias)
            && self.inspected_trait(named.def).is_none()
        {
            ty = self.payload(named);
        }
        ty
    }

    pub(crate) fn implements_trait(&self, ty: &RtType, target: &RtType) -> bool {
        let RtType::Named(named) = self.inspected_base(target) else {
            return false;
        };
        self.inspected_trait(named.def).is_some() && self.type_fits(ty, target)
    }
}

impl<'p> Fitting<'p> {
    pub(super) fn alias_payload(&mut self, named: &RtNamed) -> RtType {
        if !named.args.is_empty()
            && let Some(info) = self.program.inspected_trait(named.def)
        {
            return RtType::union(
                info.heads
                    .iter()
                    .filter_map(|head| self.receiver_for(head, &named.args, &info.variance)),
            );
        }
        self.program.declared_payload(named)
    }

    pub(super) fn arguments_fit(
        &mut self,
        mine: &[RtType],
        theirs: &[RtType],
        variance: &[(bool, bool)],
    ) -> bool {
        mine.iter()
            .zip(theirs)
            .zip(variance)
            .all(|((mine, theirs), &(given, taken))| {
                let both = !given && !taken;
                (!(given || both) || self.fits(mine, theirs))
                    && (!(taken || both) || self.fits(theirs, mine))
            })
    }

    /// A concrete trait argument can only select types the impl allows.
    /// Keep a narrower bound, or the alternatives common to two unions.
    fn within_impl_bound(&mut self, arg: &RtType, bound: &RtType) -> Option<RtType> {
        if self.fits(arg, bound) {
            return Some(arg.clone());
        }
        if self.fits(bound, arg) {
            return Some(bound.clone());
        }
        let mut common = Vec::new();
        for (ty, other) in [(arg, bound), (bound, arg)] {
            // We already tried the whole type in both directions.
            if !matches!(ty, RtType::Union(_) | RtType::Named(_)) {
                continue;
            }
            // As in Head::kept, an alias can name a union even inside
            // another union. Only one of its alternatives need fit.
            // Stay in this comparison so recursive impls remain guarded.
            let mut seen = TestedAliases::default();
            let mut pending = vec![ty.clone()];
            while let Some(part) = pending.pop() {
                match &part {
                    RtType::Never => {}
                    RtType::Union(items) => pending.extend(items.iter().rev().cloned()),
                    RtType::Named(named)
                        if matches!(self.program.type_def(named.def).kind, TypeDefKind::Alias) =>
                    {
                        if !seen.repeated(&part) {
                            pending.push(self.alias_payload(named));
                        }
                    }
                    _ if self.fits(&part, other) => common.push(part),
                    _ => {}
                }
            }
        }
        let common = RtType::union(common);
        (!matches!(common, RtType::Never)).then_some(common)
    }

    /// The runtime equivalent of the checker's `Head::kept`, for a fully
    /// known use of a trait. Bind an implementation's parameters from the
    /// trait arguments before testing those arguments in their variance.
    fn receiver_for(
        &mut self,
        head: &'p InspectedImpl,
        args: &[RtType],
        variance: &[(bool, bool)],
    ) -> Option<RtType> {
        if head.bounds.iter().all(|ty| matches!(ty, RtType::Any)) {
            return self.instantiate(head, args, variance);
        }
        // Checking T: Source<List<T>> can ask for this impl with an
        // ever larger T. Reject growth or a return to the same proof.
        // Equal depth alone does not imply a cycle: a second, deeper
        // argument can stay fixed as the first one gets smaller.
        // Other impls remain available to supply the base case.
        let mut previous =
            self.active_impls.iter().rev().filter_map(|(other, prior)| {
                std::ptr::eq(*other, head).then_some(prior.as_slice())
            });
        let same = |prior: &[RtType]| prior.iter().zip(args).all(|(a, b)| a.same(b));
        if let Some(prior) = previous.next()
            && (same(prior) || size(args)? > size(prior)? || previous.any(same))
        {
            return None;
        }
        let outer = std::mem::take(&mut self.complete);
        self.active_impls.push((head, args.to_vec()));
        let result = self.instantiate(head, args, variance);
        self.active_impls.pop();
        self.complete = outer;
        result
    }

    fn instantiate(
        &mut self,
        head: &InspectedImpl,
        args: &[RtType],
        variance: &[(bool, bool)],
    ) -> Option<RtType> {
        let mut bound = vec![None; head.bounds.len()];
        for (pattern, arg) in head.args.iter().zip(args) {
            bind(pattern, arg, &mut bound);
        }
        let mut types: Vec<_> = bound
            .iter()
            .enumerate()
            .map(|(i, ty)| {
                ty.clone()
                    .unwrap_or_else(|| RtType::Param(u32::try_from(i).expect("few parameters")))
            })
            .collect();
        for (index, limit) in head.bounds.iter().enumerate() {
            if bound[index].is_none() {
                // The checker stores dependency bounds first. As in
                // Head::kept, substitute them once, leaving cycles open.
                types[index] = limit.substitute_in(&types, Some(self.program));
            } else if !matches!(limit, RtType::Any) {
                types[index] = self.within_impl_bound(
                    &types[index],
                    &limit.substitute_in(&types, Some(self.program)),
                )?;
            }
        }
        let mine: Vec<_> = head
            .args
            .iter()
            .map(|pattern| pattern.substitute_in(&types, Some(self.program)))
            .collect();
        self.arguments_fit(&mine, args, variance)
            .then(|| head.receiver.substitute_in(&types, Some(self.program)))
    }
}

/// Nesting and widest union as written, without expanding declarations.
/// Apart from substitution, the only construction in bind() that can
/// grow a type is flattening tuple items into a union. Bounding both
/// measures leaves finitely many arguments for a given program. An
/// unresolved parameter from a recursive bound cannot prove that bound.
fn size(args: &[RtType]) -> Option<(usize, usize)> {
    fn measure(
        ty: &RtType,
        seen: &mut HashMap<Branch, usize>,
        width: &mut usize,
        closed: &mut bool,
    ) -> usize {
        if let Some(key) = ty.branch()
            && let Some(depth) = seen.get(&key)
        {
            return *depth;
        }
        if let RtType::Union(items) = ty {
            *width = (*width).max(items.len());
        }
        if matches!(ty, RtType::Param(_)) {
            *closed = false;
        }
        let mut visit = |ty: &RtType| measure(ty, seen, width, closed);
        let depth = 1 + match ty {
            RtType::Named(n) => n.args.iter().map(visit).max(),
            RtType::Implicit(m) => Some(visit(&m.payload)),
            RtType::List(t) | RtType::StringMap(t) | RtType::Type(t) | RtType::Exact(t) => {
                Some(visit(t))
            }
            RtType::Tuple(items) | RtType::Union(items) => items.iter().map(visit).max(),
            RtType::Object(o) => o
                .fields
                .iter()
                .map(|(_, _, t)| t)
                .chain(o.rests.iter().flat_map(|(k, v)| [k, v]))
                .map(visit)
                .max(),
            RtType::Callable(f) => f.params.iter().chain([&f.result]).map(visit).max(),
            _ => None,
        }
        .unwrap_or(0);
        if let Some(key) = ty.branch() {
            seen.insert(key, depth);
        }
        depth
    }
    let mut seen = HashMap::new();
    let mut width = 0;
    let mut closed = true;
    let height = args
        .iter()
        .map(|arg| measure(arg, &mut seen, &mut width, &mut closed))
        .max()
        .unwrap_or(0);
    closed.then_some((height, width))
}

fn bind(pattern: &RtType, arg: &RtType, bound: &mut [Option<RtType>]) {
    match (pattern, arg) {
        (RtType::Param(index), _) => {
            bound[*index as usize].get_or_insert_with(|| arg.clone());
        }
        (RtType::List(mine), RtType::List(theirs)) => bind(mine, theirs, bound),
        (RtType::List(mine), RtType::Tuple(items)) => {
            bind(mine, &RtType::union(items.iter().cloned()), bound);
        }
        (RtType::Tuple(mine), RtType::Tuple(theirs)) if mine.len() == theirs.len() => {
            for (mine, theirs) in mine.iter().zip(theirs.iter()) {
                bind(mine, theirs, bound);
            }
        }
        (RtType::Named(mine), RtType::Named(theirs)) if mine.def == theirs.def => {
            for (mine, theirs) in mine.args.iter().zip(&theirs.args) {
                bind(mine, theirs, bound);
            }
        }
        _ => {}
    }
}
