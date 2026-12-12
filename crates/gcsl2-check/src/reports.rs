//! Diagnostic ownership and speculative checking. A diagnostic and its
//! innermost top-level definition enter and leave the log together, even
//! when a trial replaces several reports with a single explanation.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};

use crate::function::DefId;

/// What is reported only once in a program. Keep the key through trials
/// and separately checked answers, without matching diagnostic wording.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum Once {
    TooDeep,
    MissingImport(Span),
    HiddenErrorMethod(Arc<str>, Arc<str>),
}

#[derive(PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) diagnostic: Diagnostic,
    pub(crate) owner: Option<DefId>,
    pub(crate) once: Option<Once>,
}

/// A definition or unit's diagnostics. Only the few that need a key
/// carry one in the saved answer.
#[derive(Default, Clone)]
pub(crate) struct Saved {
    pub(crate) diagnostics: Vec<Diagnostic>,
    pub(crate) once: Vec<(usize, Once)>,
}

impl Saved {
    pub(crate) fn push(&mut self, report: Report) {
        if let Some(key) = report.once {
            self.once.push((self.diagnostics.len(), key));
        }
        self.diagnostics.push(report.diagnostic);
    }
}

#[derive(Default)]
pub(crate) struct Reports {
    entries: Vec<Report>,
    errors: usize,
    first_claim: HashMap<Span, usize>,
}

impl Reports {
    pub(crate) fn push(&mut self, diagnostic: Diagnostic, owner: Option<DefId>) {
        self.record(diagnostic, owner, None);
    }

    pub(crate) fn record(
        &mut self,
        diagnostic: Diagnostic,
        owner: Option<DefId>,
        once: Option<Once>,
    ) {
        self.errors += usize::from(diagnostic.is_error());
        self.entries.push(Report {
            diagnostic,
            owner,
            once,
        });
    }

    /// Several paths through a recursive group can break the same
    /// written claim. Keep each distinct explanation at its first use.
    pub(crate) fn propagated_claim(&mut self, diagnostic: Diagnostic, owner: Option<DefId>) {
        let first = *self
            .first_claim
            .entry(diagnostic.primary.span)
            .or_insert(self.entries.len());
        let entry = Report {
            diagnostic,
            owner,
            once: None,
        };
        if !self.entries[first..].contains(&entry) {
            self.push(entry.diagnostic, entry.owner);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn error_count(&self) -> usize {
        self.errors
    }

    pub(crate) fn drain_from(&mut self, start: usize) -> impl Iterator<Item = Diagnostic> {
        self.drain_reports(start).map(|entry| entry.diagnostic)
    }

    pub(crate) fn drain_reports(&mut self, start: usize) -> impl Iterator<Item = Report> {
        let removed = self.entries.drain(start..);
        for (i, entry) in removed.as_slice().iter().enumerate() {
            let diagnostic = &entry.diagnostic;
            self.errors -= usize::from(diagnostic.is_error());
            let at = diagnostic.primary.span;
            if self.first_claim.get(&at) == Some(&(start + i)) {
                self.first_claim.remove(&at);
            }
        }
        removed
    }

    pub(crate) fn take(&mut self) -> Vec<Report> {
        self.errors = 0;
        self.first_claim.clear();
        std::mem::take(&mut self.entries)
    }

    pub(crate) fn finish(&mut self) -> Vec<Diagnostic> {
        // Keep every owner's copy until the program's committed reports
        // are in order. A discarded trial or an unused answer cannot win.
        let mut seen = HashSet::new();
        self.take()
            .into_iter()
            .filter_map(|entry| {
                if let Some(key) = entry.once
                    && !seen.insert(key)
                {
                    return None;
                }
                Some(entry.diagnostic)
            })
            .collect()
    }
}

impl crate::Checker<'_> {
    pub(crate) fn replay_reports(&mut self, diagnostics: &[Diagnostic], once: &[(usize, Once)]) {
        let mut keys = once.iter().peekable();
        for (index, diagnostic) in diagnostics.iter().enumerate() {
            let key = keys
                .next_if(|(at, _)| *at == index)
                .map(|(_, key)| key.clone());
            if matches!(key, Some(Once::TooDeep)) {
                if self.too_deep {
                    continue;
                }
                self.too_deep = true;
            }
            self.diagnostics
                .record(diagnostic.clone(), self.checking_definition(), key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2_diagnostics::{FileId, Span, TextRange};

    #[test]
    fn propagated_claims_keep_distinct_errors_and_follow_the_trial_log() {
        let mut log = Reports::default();
        let at = Span::new(FileId::from_index(0), TextRange::default());
        let claim = |text: &str| Diagnostic::error(text, at);
        log.push(claim("other report"), None);
        log.propagated_claim(claim("message"), Some(DefId(0)));
        log.propagated_claim(claim("division"), Some(DefId(0)));
        log.propagated_claim(claim("message"), Some(DefId(0)));
        log.propagated_claim(claim("message"), Some(DefId(1)));
        assert_eq!(log.error_count(), 4);
        drop(log.drain_from(0));
        log.propagated_claim(claim("message"), Some(DefId(0)));
        assert_eq!(log.take().len(), 1);
    }

    #[test]
    fn a_partial_drain_removes_the_owners_of_all_discarded_reports() {
        let mut log = Reports::default();
        let at = Span::new(FileId::from_index(0), TextRange::default());
        log.push(Diagnostic::error("kept", at), Some(DefId(0)));
        let mark = log.len();
        log.push(Diagnostic::error("replaced", at), Some(DefId(1)));
        log.push(Diagnostic::error("discarded", at), Some(DefId(2)));
        assert_eq!(log.drain_from(mark).next().unwrap().message, "replaced");
        assert_eq!(log.error_count(), 1);
        log.push(Diagnostic::error("replacement", at), Some(DefId(3)));
        let reports = log.take();
        assert_eq!(reports[1].owner, Some(DefId(3)));
        assert_eq!(log.error_count(), 0);
    }
}
