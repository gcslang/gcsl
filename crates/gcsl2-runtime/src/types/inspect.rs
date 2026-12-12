//! A generic trait's arguments select the same receivers as in the checker.
//! Keep the usual stack of assumed pairs while specializing each generic
//! trait use, since a receiver can refer back to its trait.

use super::{Fitting, InspectedImpl, Program, RtNamed, RtType, TypeDefKind};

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

impl Fitting<'_> {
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
        fn parts(ty: &RtType) -> &[RtType] {
            match ty {
                RtType::Union(parts) => parts,
                _ => std::slice::from_ref(ty),
            }
        }
        let arg = self.program.inspected_base(arg);
        let bound = self.program.inspected_base(bound);
        let mut common = Vec::new();
        for (ty, other) in [(&arg, &bound), (&bound, &arg)] {
            common.extend(
                parts(ty)
                    .iter()
                    .filter(|part| self.fits(part, other))
                    .cloned(),
            );
        }
        let common = RtType::union(common);
        (!matches!(common, RtType::Never)).then_some(common)
    }

    /// The runtime equivalent of the checker's `Head::kept`, for a fully
    /// known use of a trait. Bind an implementation's parameters from the
    /// trait arguments before testing those arguments in their variance.
    fn receiver_for(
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
                types[index] = limit.substitute(&types);
            } else if !matches!(limit, RtType::Any) {
                types[index] = self.within_impl_bound(&types[index], &limit.substitute(&types))?;
            }
        }
        let mine: Vec<_> = head
            .args
            .iter()
            .map(|pattern| pattern.substitute(&types))
            .collect();
        self.arguments_fit(&mine, args, variance)
            .then(|| head.receiver.substitute(&types))
    }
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
