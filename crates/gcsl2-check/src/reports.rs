//! Diagnostic ownership and speculative checking. A diagnostic and its
//! innermost top-level definition enter and leave the log together, even
//! when a trial replaces several reports with a single explanation.

use gcsl2_diagnostics::Diagnostic;

use crate::function::DefId;

#[derive(Default)]
pub(crate) struct Reports {
    entries: Vec<(Diagnostic, Option<DefId>)>,
    errors: usize,
}

impl Reports {
    pub(crate) fn push(&mut self, diagnostic: Diagnostic, owner: Option<DefId>) {
        self.errors += usize::from(diagnostic.is_error());
        self.entries.push((diagnostic, owner));
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn error_count(&self) -> usize {
        self.errors
    }

    pub(crate) fn drain_from(&mut self, start: usize) -> impl Iterator<Item = Diagnostic> {
        let removed = self.entries.drain(start..);
        self.errors -= removed
            .as_slice()
            .iter()
            .filter(|(d, _)| d.is_error())
            .count();
        removed.map(|(diagnostic, _)| diagnostic)
    }

    pub(crate) fn take(&mut self) -> Vec<(Diagnostic, Option<DefId>)> {
        self.errors = 0;
        std::mem::take(&mut self.entries)
    }

    pub(crate) fn finish(&mut self) -> Vec<Diagnostic> {
        self.take()
            .into_iter()
            .map(|(diagnostic, _)| diagnostic)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2_diagnostics::{FileId, Span, TextRange};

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
        assert_eq!(reports[1].1, Some(DefId(3)));
        assert_eq!(log.error_count(), 0);
    }
}
