//! Static evaluation explanations. All three views share the semantic
//! worker's analysis, open document revision and negotiated encoding.

use gcsl2::{EvaluationKind, TextSize};
use lsp_types::{InlayHint, InlayHintLabel, Range};
use serde_json::{Value, json};

use super::View;

pub(super) const METHOD: &str = "gcsl2/explainEvaluation";

impl View<'_> {
    pub(super) fn explain_evaluation(&self, at: TextSize) -> Option<Value> {
        let steps: Vec<_> = self
            .analysis
            .explain_evaluation(self.file, at)
            .map(|step| {
                json!({
                    "range": self.lines.range(step.at.range, self.encoding),
                    "kind": labels(step.kind).0,
                    "detail": step.detail,
                })
            })
            .collect();
        let range = steps.first()?["range"].clone();
        let mut result = json!({"range": range});
        result["steps"] = Value::Array(steps);
        Some(result)
    }

    pub(super) fn add_evaluation_hover(
        &self,
        at: TextSize,
        markdown: bool,
        value: &mut String,
    ) -> Option<Range> {
        // A short explanation belongs on hover. The full chain, with
        // locations, is available on request.
        let mut steps = self.analysis.explain_evaluation(self.file, at);
        let first = steps.next()?;
        value.push_str(if markdown {
            "\n\n**Evaluation**\n\n"
        } else {
            "\n\nEvaluation\n"
        });
        value.push_str(first.detail);
        if let Some(input) = steps.next() {
            value.push(' ');
            value.push_str(input.detail);
        }
        // A try's type covers its full body. Returning that range could
        // hide the more specific hover for a nested operation.
        Some(self.lines.range(first.at.range, self.encoding))
    }

    pub(super) fn add_evaluation_hints(&self, range: Range, hints: &mut Vec<InlayHint>) {
        let facts = self.analysis.evaluations(self.file);
        let visible = self
            .lines
            .on_lines(facts, range, |fact| usize::from(fact.at.range.start()));
        if visible.is_empty() {
            return;
        }
        for fact in visible {
            let position = self
                .lines
                .position(usize::from(fact.at.range.end()), self.encoding);
            if !(range.start..=range.end).contains(&position) {
                continue;
            }
            let tooltip = self
                .analysis
                .explain_evaluation(self.file, fact.at.range.start())
                .next();
            hints.push(InlayHint {
                position,
                label: InlayHintLabel::String(labels(fact.kind).1.into()),
                kind: None,
                padding_left: Some(true),
                padding_right: Some(false),
                text_edits: None,
                tooltip: tooltip.map(|step| step.detail.to_owned().into()),
                data: None,
            });
        }
        hints.sort_by_key(|hint| hint.position);
    }
}

/// Machine-readable step kinds and the short labels shown in the editor.
fn labels(kind: EvaluationKind) -> (&'static str, &'static str) {
    use EvaluationKind::*;
    match kind {
        Ordered => ("ordered", "[ordered]"),
        OrderedCallback => ("orderedCallback", "[ordered callback]"),
        Parallel => ("parallel", "[wait for branches]"),
        Defer => ("defer", "[on exit]"),
        ForwardedCallback => ("forwardedCallback", "[caller decides]"),
        Guard | UnitGuard | ControlGuard => ("guard", "[guard]"),
        Try { guard: true, .. } => ("guardTry", "[guard]"),
        Try { ordered: true, .. } => ("orderedTry", "[ordered]"),
        Try {
            fallible: true,
            list: true,
            ..
        } => ("tryList", "[may scan]"),
        Try { .. } => ("try", "[on demand]"),
        Map => ("map", "[per item]"),
        Filter => ("filter", "[on demand]"),
        FallibleFilter => ("fallibleFilter", "[test can fail]"),
        Take => ("take", "[prefix]"),
        First => ("first", "[one item]"),
        FirstMatching => ("firstMatching", "[may scan]"),
        Length => ("length", "[count]"),
        Sort => ("sort", "[all items]"),
    }
}
