//! Callable inspection records the declaration's types, independently
//! of which arguments reach it at run time.

use std::sync::Arc;

use super::{BodyId, Checker, FnTy, HashMap, Ty};
use gcsl2_runtime::ir::Signature;
use gcsl2_runtime::types::RtType;

impl Checker<'_> {
    /// Keep the types a host needs to call this body, or to supply it
    /// as another callable's argument. A generic stand-in can't prove a
    /// signature after the type of the specific instance has been lost.
    pub(crate) fn record_host_signature(&mut self, body: BodyId, ty: &FnTy) {
        // Calls through a narrower signature need this in standalone
        // programs too. The rest of the signature is only for the host.
        if ty.params.iter().any(|param| param.ty.holds_var()) {
            self.builder.set_generic_inputs(body);
        }
        if self.standard_host_only() {
            return;
        }
        let mut params = Vec::with_capacity(ty.params.len() + 1);
        let mut needs_instance = false;
        for param in &ty.params {
            params.push(self.rt_type(&param.ty, &HashMap::new()).unwrap_or_else(|| {
                needs_instance = true;
                RtType::Any
            }));
        }
        let result = if needs_instance {
            None
        } else {
            self.rt_type(&ty.result, &HashMap::new())
        };
        self.builder
            .set_host_signature(body, params, result, needs_instance);
        // A host's argument is converted as a call written here
        // converts it: whatever its own type, to the parameter's.
        let coercions = ty
            .params
            .iter()
            .map(|param| self.full_coercion(&param.ty).map(Arc::new))
            .collect();
        self.builder.set_host_coercions(body, coercions);
    }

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
