//! Rendering a complete value with user-defined debug forms.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{Lazy, Machine, NodeId, NodeKind, Task, Value, passes};

/// The value holds each mark alive while its debug method runs, even
/// across a suspended request. Its address indexes the corresponding
/// method result on the value stack.
pub(super) struct Showing {
    value: Value,
    indices: HashMap<usize, usize>,
}

impl Machine<'_> {
    /// A shared mark gives its form once, wherever it appears. Look
    /// behind a mark only if it has no debug method of its own.
    pub(super) fn show(&mut self, id: NodeId) {
        let node = self.code().node(id);
        let NodeKind::ShowBy { by, .. } = &node.kind else {
            unreachable!("only a show node shows");
        };
        let (tests, span) = (by.tests.clone(), node.span);
        let value = self.pop();
        let Value::Function(project) = self.pop().plain() else {
            unreachable!("the checker gives a show node a function that gives forms");
        };
        let mut pending = vec![&value];
        let mut seen = HashSet::new();
        let mut indices = HashMap::new();
        let mut forms = Vec::new();
        while let Some(part) = pending.pop() {
            let Some(address) = part.container_address() else {
                continue;
            };
            if !seen.insert(address) {
                continue;
            }
            match part {
                Value::Marked(marked)
                    if tests.iter().any(|test| passes(self.program, test, part)) =>
                {
                    indices.insert(address, forms.len());
                    forms.push(Lazy::call(
                        project.clone(),
                        vec![Some(Lazy::done(Value::Marked(marked.clone())))],
                        span,
                        self.context.clone(),
                        true,
                    ));
                }
                Value::Marked(marked) => pending.push(&marked.value),
                Value::List(list) => pending.extend(list.parts().filter_map(Lazy::computed)),
                Value::Object(object) => {
                    pending.extend(object.fields().iter().filter_map(Lazy::computed))
                }
                _ => {}
            }
        }
        self.tasks
            .push(Task::ShowRender(Box::new(Showing { value, indices })));
        // The first discovered is forced first, deepest on the stack.
        for form in forms.into_iter().rev() {
            self.force_later(form);
        }
    }

    /// Write each occurrence, looking up its form without a second
    /// linear search for every mark.
    pub(super) fn render(&mut self, showing: &Showing) {
        let base = self.values.len() - showing.indices.len();
        let mut text = String::new();
        crate::value::write_shown(&mut text, &showing.value, &|marked| {
            let index = showing.indices.get(&Arc::as_ptr(marked).addr())?;
            let Value::String(text) = self.values[base + index].plain_ref() else {
                unreachable!("the checker guarantees `debugString` gives a string")
            };
            Some(text.as_ref())
        })
        .expect("writing to a string cannot fail");
        self.values.truncate(base);
        self.values.push(Value::String(text.into()));
    }
}
