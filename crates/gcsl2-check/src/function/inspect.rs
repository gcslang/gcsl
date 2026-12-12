//! Callable inspection records the declaration's types, independently
//! of which arguments reach it at run time.

use super::{BodyId, Checker, FnTy, HashMap, Ty};
use gcsl2_runtime::ir::Signature;
use gcsl2_runtime::types::RtType;

impl Checker<'_> {
    pub(crate) fn record_signature(&mut self, body: BodyId, ty: &FnTy) {
        if !self.modules.inspects() {
            return;
        }
        let params = ty
            .params
            .iter()
            .map(|param| {
                let bound = param.ty.vars_as_bounds();
                let ty = self.rt_type(&bound, &HashMap::new()).unwrap_or(RtType::Any);
                (param.name.clone().unwrap_or_default(), ty, param.default)
            })
            .collect();
        let throws = self.inspected_throws(ty);
        self.builder
            .set_signature(body, Signature { params, throws });
    }

    pub(super) fn inspected_throws(&mut self, ty: &FnTy) -> RtType {
        // A callable parameter may throw any error. Inspection doesn't
        // chase the argument supplied at any particular call.
        let errors = match ty.throws.as_deref() {
            Some(throws) if throws.params.is_empty() => throws.errors.clone(),
            _ => self.error_ty().unwrap_or(Ty::Never),
        };
        self.rt_type(&errors.vars_as_bounds(), &HashMap::new())
            .unwrap_or(RtType::Any)
    }
}
