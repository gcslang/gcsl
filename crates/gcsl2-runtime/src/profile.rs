//! Opt-in observations of a running request. No graph handles or values
//! survive in a profile. One representative cause per site bounds storage
//! independently of loop counts and the number of calls to a function.

use std::collections::HashMap;

use gcsl2_diagnostics::Span;

use crate::TraceStep;

/// Work observed at a source location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvaluationEvent {
    /// Began computing a lazy value. Resuming it after a wait does not count.
    Started,
    /// Began computing a step of a block, including guards and ordered calls.
    Step,
    /// Found a computed value at a read with a known source location.
    Reused,
    /// Issued a call to the host.
    HostCall,
    /// The host answered with a result that was still pending.
    Pending,
}

/// One kind of work at one source location. Several lazy values may
/// originate at the same place.
#[derive(Debug)]
pub struct EvaluationSite {
    /// Where the work was done, or where a computed value was read.
    pub place: Span,
    /// Which kind of work this counts.
    pub event: EvaluationEvent,
    /// How many times the evaluator observed this event.
    pub count: u64,
    /// What needed the first occurrence, innermost first. May be empty
    /// for the root of a request or for work with no recorded reader.
    pub chain: Vec<TraceStep>,
}

/// Counts and sample causes for the profiled steps of a request. Keep
/// one profile per request so that spans refer to the same source map.
#[derive(Debug)]
pub struct EvaluationProfile {
    limit: usize,
    index: HashMap<(Span, EvaluationEvent), usize>,
    sites: Vec<EvaluationSite>,
    omitted: u64,
}

impl Default for EvaluationProfile {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl EvaluationProfile {
    /// Keep up to `limit` distinct pairs of location and event, in order
    /// of first observation. A sample keeps up to 32 steps.
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            index: HashMap::new(),
            sites: Vec::new(),
            omitted: 0,
        }
    }

    /// Counts for the sites retained so far, in order of first observation.
    pub fn sites(&self) -> &[EvaluationSite] {
        &self.sites
    }

    /// Number of events from sites beyond the limit. Retained sites keep
    /// counting even when there is no more room for other sites.
    pub fn omitted(&self) -> u64 {
        self.omitted
    }

    pub(crate) fn record(
        &mut self,
        place: Span,
        event: EvaluationEvent,
        cause: impl FnOnce() -> Vec<TraceStep>,
    ) {
        let key = (place, event);
        if let Some(&i) = self.index.get(&key) {
            self.sites[i].count = self.sites[i].count.saturating_add(1);
        } else if self.sites.len() < self.limit {
            self.index.insert(key, self.sites.len());
            self.sites.push(EvaluationSite {
                place,
                event,
                count: 1,
                chain: cause(),
            });
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }
}
