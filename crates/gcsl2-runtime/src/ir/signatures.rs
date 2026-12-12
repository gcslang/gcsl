//! Inspection metadata lives beside the code. Linking moves a signature
//! with its body and renumbers its types, without changing code identity.

use super::{BodyId, Fragment, HashMap, Program, ProgramBuilder, Slot};
use crate::types::RtType;
use gcsl2_diagnostics::{FileId, SourceMap, Span};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

/// Shared with the loader. Build a line index only for files whose
/// locations a program actually inspects.
#[derive(Clone, Debug)]
pub(crate) struct Locations {
    sources: Arc<SourceMap>,
    paths: Arc<HashMap<FileId, PathBuf>>,
    lines: Vec<OnceLock<Box<[usize]>>>,
}

impl Program {
    pub(crate) fn source_text(&self, span: Span) -> crate::Value {
        let Some(locations) = self
            .inspected_types
            .as_ref()
            .and_then(|info| info.locations.as_ref())
        else {
            return crate::Value::from("");
        };
        crate::Value::from(
            &locations.sources.file(span.file).text()[std::ops::Range::<usize>::from(span.range)],
        )
    }

    /// Makes the source locations of inspected definitions available.
    pub fn set_inspection_sources(
        &mut self,
        sources: &Arc<SourceMap>,
        paths: &Arc<HashMap<FileId, PathBuf>>,
    ) {
        if let Some(info) = &mut self.inspected_types
            && info.inspect_sources
        {
            info.locations = Some(Locations {
                sources: sources.clone(),
                paths: paths.clone(),
                lines: vec![OnceLock::new(); sources.len()],
            });
        }
    }

    pub(crate) fn location(&self, span: Span) -> Option<(&str, &str, i64)> {
        let info = self.inspected_types.as_ref()?.locations.as_ref()?;
        let file = info.sources.file(span.file);
        let lines = info.lines[span.file.index() as usize].get_or_init(|| {
            file.text()
                .match_indices('\n')
                .map(|(index, _)| index)
                .collect()
        });
        let line = lines.partition_point(|&line| line < usize::from(span.range.start())) + 1;
        let directory = info
            .paths
            .get(&span.file)
            .and_then(|path| path.parent())
            .and_then(|path| path.to_str())
            .unwrap_or_default();
        Some((
            directory,
            file.name(),
            i64::try_from(line).expect("file offsets fit in 32 bits"),
        ))
    }
}

/// The declared parameters and possible errors of a callable.
#[derive(Clone, Debug)]
pub struct Signature {
    /// Each parameter's name, type and whether it has a default.
    pub params: Vec<(Arc<str>, RtType, bool)>,
    /// The union of possible errors.
    pub throws: RtType,
    /// The source of a thunk and the slots of its parts.
    pub explanation: Option<Box<Explanation>>,
}

/// How to observe an invocation of a thunk.
#[derive(Clone, Debug)]
pub struct Explanation {
    /// Where the body expression was written.
    pub source: Span,
    /// Each part in report order, with its slot in this invocation.
    pub parts: Vec<(Span, Slot)>,
}

#[derive(Clone, Debug)]
pub(crate) struct InspectedBody {
    pub(crate) signature: Signature,
    /// Named arguments of the entry which made this kind's thunk. The
    /// slots belong to the enclosing body, even for unused arguments.
    pub(crate) fixed: Vec<(Arc<str>, Slot)>,
}

impl InspectedBody {
    pub(super) fn new(signature: Signature, args: FixedArgs) -> Self {
        // The thunk captures all fixed arguments. Inspection sees just
        // the named ones, with the visible binding of each name.
        let mut fixed = Vec::with_capacity(args.len());
        let mut positions = HashMap::new();
        for (name, slot) in args {
            let Some(name) = name else { continue };
            if let Some(&index) = positions.get(&name) {
                fixed[index] = (name, slot);
            } else {
                positions.insert(name.clone(), fixed.len());
                fixed.push((name, slot));
            }
        }
        Self { signature, fixed }
    }

    pub(super) fn retabled(&self, types: &[u32]) -> Self {
        let mut copy = self.clone();
        for (_, ty, _) in &mut copy.signature.params {
            *ty = ty.retabled(types);
        }
        copy.signature.throws = copy.signature.throws.retabled(types);
        copy
    }
}

/// Appending changes lets a trial undo even a late adjustment of the
/// errors of an already checked recursive function.
#[derive(Clone, Debug)]
pub(super) enum Record {
    Signature(BodyId, Signature),
    Throws(BodyId, RtType),
    Fixed(BodyId, FixedArgs),
}

type FixedArgs = Vec<(Option<Arc<str>>, Slot)>;
pub(super) type Fixed = HashMap<BodyId, FixedArgs>;

impl ProgramBuilder {
    /// Keep this callable's signature for inspection.
    pub fn set_signature(&mut self, body: BodyId, signature: Signature) {
        self.signatures.push(Record::Signature(body, signature));
    }

    /// Update the errors of a function after checking a recursive call.
    pub fn set_throws(&mut self, body: BodyId, throws: RtType) {
        self.signatures.push(Record::Throws(body, throws));
    }

    /// A kind's thunk captures all its entry's arguments.
    pub fn set_fixed_args(&mut self, body: BodyId, args: FixedArgs) {
        self.signatures.push(Record::Fixed(body, args));
    }

    pub(super) fn take_signatures(&mut self) -> (HashMap<BodyId, Signature>, Fixed) {
        let mut bodies = HashMap::new();
        let mut arguments = Fixed::new();
        for record in std::mem::take(&mut self.signatures) {
            match record {
                Record::Signature(body, signature) => {
                    bodies.insert(body, signature);
                }
                Record::Throws(body, throws) => {
                    if let Some(info) = bodies.get_mut(&body) {
                        info.throws = throws;
                    }
                }
                Record::Fixed(body, fixed) => {
                    arguments.insert(body, fixed);
                }
            }
        }
        (bodies, arguments)
    }
}

impl Fragment {
    pub(crate) fn inspected_body(&self, body: BodyId) -> Option<&InspectedBody> {
        let index = self
            .signatures
            .binary_search_by_key(&body.index(), |(id, _)| id.index())
            .ok()?;
        Some(&self.signatures[index].1)
    }
}
