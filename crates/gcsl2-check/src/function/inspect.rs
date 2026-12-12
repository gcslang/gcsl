//! Callable inspection records the declaration's types, independently
//! of which arguments reach it at run time.

use super::{BodyId, Checker, FnTy, HashMap, Ty};
use gcsl2_runtime::ir::Signature;
use gcsl2_runtime::types::RtType;

impl Checker<'_> {
    pub(crate) fn record_signature(&mut self, body: BodyId, ty: &FnTy) {
        self.record_body_signature(body, ty, false, None);
    }

    pub(super) fn record_body_signature(
        &mut self,
        body: BodyId,
        ty: &FnTy,
        calls_parameter: bool,
        explanation: Option<Box<gcsl2_runtime::ir::Explanation>>,
    ) {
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
        // A captured callback belongs to the surrounding callable. The
        // checker propagates its errors there, so it has no position in
        // this body's signature. Inspection still has to account for it.
        let throws = if calls_parameter {
            self.inspected_errors(None)
        } else {
            self.inspected_throws(ty)
        };
        self.builder.set_signature(
            body,
            Signature {
                params,
                throws,
                explanation,
            },
        );
    }

    pub(super) fn inspected_throws(&mut self, ty: &FnTy) -> RtType {
        // A callable parameter may throw any error. Inspection doesn't
        // chase the argument supplied at any particular call.
        self.inspected_errors(
            ty.throws
                .as_deref()
                .filter(|throws| !throws.calls_parameter())
                .map(|throws| &throws.errors),
        )
    }

    fn inspected_errors(&mut self, errors: Option<&Ty>) -> RtType {
        let errors = errors
            .cloned()
            .or_else(|| self.error_ty())
            .unwrap_or(Ty::Never);
        self.rt_type(&errors.vars_as_bounds(), &HashMap::new())
            .unwrap_or(RtType::Any)
    }
}
