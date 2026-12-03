//! Loading a program and binding its operations.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use gcsl2_check::{ExternKind, HostDeclaration};
use gcsl2_runtime::ir::OpId;
use gcsl2_runtime::{CodeIdentities, Graph, HostData, Issue, LazyValue, RawAnswer, RawCall};

use crate::request::{Answer, Call, Fulfil, Handle, Pending, Request, Want};
use crate::session::FileChecked;
use crate::{
    CallId, Diagnostic, FileId, Files, Jobs, MarkId, Need, Options, Order, RtType, Session,
    SourceMap, Span, Value,
};

/// The files, checker jobs and operation bindings used to load a program.
pub struct Load<'a> {
    /// The source of files and imports.
    pub files: Arc<dyn Files>,
    /// The host's file extensions.
    pub options: Options,
    /// The name of the starting module, if the host gives it one.
    pub module_name: Option<&'a str>,
    /// How to run the front end's jobs.
    pub jobs: &'a dyn Jobs,
    /// The declarations the host implements.
    pub bindings: Bindings,
}

/// What loading found, including any warnings.
pub struct Loaded {
    /// The program, if loading found no errors.
    pub program: Option<Program>,
    /// Diagnostics in the order of the source.
    pub diagnostics: Vec<Diagnostic>,
    /// The source text referred to by diagnostics, calls and demands.
    pub sources: Arc<SourceMap>,
}

/// The implementations to use for a program's extern declarations.
#[derive(Default)]
pub struct Bindings {
    entries: BTreeMap<String, Binding>,
    defer: bool,
    record: bool,
}

enum Binding {
    Operation(Arc<dyn Operation>),
    Type(TypeId),
}

impl Binding {
    fn kind(&self) -> ExternKind {
        match self {
            Self::Operation(_) => ExternKind::Fn,
            Self::Type(_) => ExternKind::Type,
        }
    }
}

impl Bindings {
    /// Starts with no bindings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Leaves every operation waiting for an answer that never arrives.
    pub fn nothing() -> Self {
        Self {
            defer: true,
            ..Self::new()
        }
    }

    /// Binds an operation by its `module:name`, replacing any earlier binding.
    pub fn operation(&mut self, name: &str, operation: impl Operation) -> &mut Self {
        self.entries
            .insert(name.to_owned(), Binding::Operation(Arc::new(operation)));
        self
    }

    /// Associates an extern declaration with the Rust type of its data.
    pub fn extern_type<T: HostData>(&mut self, name: &str) -> &mut Self {
        self.entries
            .insert(name.to_owned(), Binding::Type(TypeId::of::<T>()));
        self
    }

    /// Gives unbound operations pending answers. A demand names each call
    /// whose answer a request needs.
    pub fn defer_all(&mut self) -> &mut Self {
        self.defer = true;
        self.record = true;
        self
    }
}

/// A host implementation of an operation.
pub trait Operation: Send + Sync + 'static {
    /// Answers a call on the thread that issued it.
    fn call(&self, call: &Call<'_>) -> Answer;

    /// How far to compute each argument before calling this operation.
    /// An empty slice leaves every argument lazy.
    fn needs(&self) -> &[Need] {
        &[]
    }
}

impl<F> Operation for F
where
    F: Fn(&Call<'_>) -> Answer + Send + Sync + 'static,
{
    fn call(&self, call: &Call<'_>) -> Answer {
        self(call)
    }
}

/// A checked program with a graph of values shared by all its requests.
#[derive(Clone)]
pub struct Program(pub(crate) Arc<ProgramData>);

impl std::fmt::Debug for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Program").finish_non_exhaustive()
    }
}

pub(crate) struct ProgramData {
    pub(crate) graph: Arc<Graph>,
    pub(crate) sources: Arc<SourceMap>,
    pub(crate) paths: HashMap<FileId, PathBuf>,
    pub(crate) root_type: RtType,
    pub(crate) identities: Mutex<CodeIdentities>,
    pub(crate) deferred: Option<Mutex<HashMap<CallId, DeferredCall>>>,
    extern_types: HashMap<MarkId, TypeId>,
}

impl Program {
    /// Loads a file with the files it can see and the modules it imports.
    ///
    /// # Errors
    ///
    /// If the entry file cannot be read.
    pub fn load_file(load: Load<'_>, path: &Path) -> std::io::Result<Loaded> {
        let (result, _) = Self::file(load, &mut SourceMap::new(), path, true)?;
        Ok(result)
    }

    /// Loads a standalone file from text. Relative imports start at the
    /// directory in `name`.
    pub fn load_text(load: Load<'_>, name: &str, text: &str) -> Loaded {
        Self::text(load, &mut SourceMap::new(), name, text, true)
    }

    pub(crate) fn file(
        load: Load<'_>,
        sources: &mut SourceMap,
        path: &Path,
        bind: bool,
    ) -> std::io::Result<(Loaded, PathBuf)> {
        let mut session = Session::once(load.files, &load.options, sources);
        let checked = session.file_checked(load.jobs, path, false, load.module_name);
        session.add_files(sources);
        let checked = checked?;
        let path = checked.path.clone();
        Ok((
            Self::from_checked(checked, sources, session.paths(), load.bindings, bind),
            path,
        ))
    }

    pub(crate) fn text(
        load: Load<'_>,
        sources: &mut SourceMap,
        name: &str,
        text: &str,
        bind: bool,
    ) -> Loaded {
        let mut session = Session::once(load.files, &load.options, sources);
        let checked = session.text_checked(load.jobs, name, text, load.module_name);
        session.add_files(sources);
        Self::from_checked(checked, sources, session.paths(), load.bindings, bind)
    }

    fn from_checked(
        mut checked: FileChecked,
        sources: &SourceMap,
        paths: HashMap<FileId, PathBuf>,
        bindings: Bindings,
        bind: bool,
    ) -> Loaded {
        let sources = Arc::new(sources.clone());
        let mut program = None;
        if let Some(mut ir) = checked.program.take()
            && !checked.diagnostics.iter().any(Diagnostic::is_error)
        {
            let operations = bind.then(|| bind_operations(&mut checked, &bindings, &mut ir));
            let ir = Arc::new(ir);
            if !checked.diagnostics.iter().any(Diagnostic::is_error) {
                program = Some(Self(Arc::new_cyclic(|this| {
                    let graph = match operations {
                        Some(operations) => Graph::with_operations(
                            ir.clone(),
                            Arc::new(Issuer {
                                program: this.clone(),
                                operations,
                            }),
                        ),
                        None => Graph::new(ir.clone()),
                    };
                    let extern_types = checked
                        .host_declarations
                        .into_iter()
                        .filter_map(|decl| {
                            let Binding::Type(ty) = bindings.entries.get(decl.name.as_ref())?
                            else {
                                return None;
                            };
                            Some((decl.mark?, *ty))
                        })
                        .collect();
                    ProgramData {
                        graph: Arc::new(graph),
                        root_type: checked.root_type,
                        paths,
                        sources: sources.clone(),
                        identities: Mutex::new(CodeIdentities::new(ir)),
                        deferred: bindings.record.then(Default::default),
                        extern_types,
                    }
                })));
            }
        }
        crate::sort_diagnostics(&mut checked.diagnostics, &checked.order);
        Loaded {
            program,
            sources,
            diagnostics: checked.diagnostics,
        }
    }

    /// The source text for locations reported by this program.
    pub fn sources(&self) -> &Arc<SourceMap> {
        &self.0.sources
    }

    /// The result of the file loaded, which can be requested as a value.
    pub fn root(&self) -> Handle {
        Handle::new(self, self.0.graph.entry(), self.0.root_type.clone())
    }

    /// Makes a request that can run on any thread.
    pub fn request(&self, want: Want) -> Request {
        Request::new(self, want)
    }

    /// Makes a result that a host can give later.
    pub fn pending(&self) -> (Pending, Fulfil) {
        Pending::new(self)
    }

    pub(crate) fn wrap_value(&self, value: crate::Value, ty: RtType) -> Handle {
        Handle::new(self, LazyValue::computed(value), ty)
    }

    pub(crate) fn entry_place(&self) -> Span {
        let ir = self.0.graph.program();
        ir.fragment(ir.entry()).node(ir.root()).span
    }

    pub(crate) fn accepts_raw(&self, value: &Value) -> bool {
        value.is_host_value(|value| {
            let data: &dyn std::any::Any = value.data().as_ref();
            self.0.extern_types.get(&value.mark().id) == Some(&data.type_id())
        })
    }
}

struct BoundOperation {
    implementation: Option<Arc<dyn Operation>>,
    needs: Vec<Need>,
}

fn bind_operations(
    checked: &mut FileChecked,
    bindings: &Bindings,
    ir: &mut gcsl2_runtime::ir::Program,
) -> Vec<BoundOperation> {
    let mut by_span = HashMap::new();
    let mut by_name: BTreeMap<&str, Vec<&HostDeclaration>> = BTreeMap::new();
    for declaration in &checked.host_declarations {
        by_span.insert(declaration.span, declaration);
        by_name
            .entry(&declaration.name)
            .or_default()
            .push(declaration);
    }
    let entry = ir.fragment(ir.entry()).node(ir.root()).span;
    for (name, binding) in &bindings.entries {
        let valid = name
            .split_once(':')
            .is_some_and(|(_, declaration)| !declaration.is_empty());
        match by_name.get(name.as_str()).map(Vec::as_slice) {
            _ if !valid => checked.diagnostics.push(Diagnostic::error(
                format!("binding `{name}` needs a name of the form `module:name`"),
                entry,
            )),
            None => checked.diagnostics.push(Diagnostic::warning(
                format!("binding `{name}` names no declaration"),
                entry,
            )),
            Some([declaration]) if declaration.kind == Some(binding.kind()) => {}
            Some([declaration]) => checked.diagnostics.push(Diagnostic::error(
                format!("binding `{name}` has the wrong declaration kind"),
                declaration.span,
            )),
            Some(declarations) => checked.diagnostics.push(Diagnostic::error(
                format!("binding `{name}` names more than one declaration"),
                declarations[0].span,
            )),
        }
    }
    let binding_for = |span| {
        let declaration = by_span.get(&span)?;
        bindings.entries.get(declaration.name.as_ref())
    };
    let mut diagnostics = Vec::new();
    if !bindings.defer {
        for used in &checked.externs {
            if used.kind == ExternKind::Fn && binding_for(used.declared).is_none() {
                let name = by_span
                    .get(&used.declared)
                    .map_or(used.name.as_ref(), |declaration| &declaration.name);
                diagnostics.push(
                    Diagnostic::error(format!("no host performs `{name}`"), used.at)
                        .with_primary_label("this uses it")
                        .with_label(used.declared, "the operation is declared here"),
                );
            }
        }
    }
    let operations = checked
        .operations
        .iter()
        .enumerate()
        .map(|(index, &span)| {
            if let Some(declaration) = by_span.get(&span) {
                ir.name_operation(index, declaration.name.clone());
            }
            let operation = &ir.operations()[index];
            let implementation = match binding_for(span) {
                Some(Binding::Operation(operation)) => Some(operation.clone()),
                _ => None,
            };
            let needs = implementation
                .as_ref()
                .map_or(&[][..], |operation| operation.needs());
            let needs = if needs.is_empty() {
                vec![Need::Lazy; operation.params.len()]
            } else {
                if needs.len() != operation.params.len() {
                    diagnostics.push(Diagnostic::error(
                        format!(
                            "binding `{}` needs one entry for each parameter",
                            operation.name
                        ),
                        span,
                    ));
                }
                needs.to_vec()
            };
            BoundOperation {
                implementation,
                needs,
            }
        })
        .collect();
    checked.diagnostics.extend(diagnostics);
    operations
}

struct Issuer {
    // The graph owns the issuer. The issuer borrows the program while
    // calling the host, so the graph and bindings can be dropped together.
    program: Weak<ProgramData>,
    operations: Vec<BoundOperation>,
}

pub(crate) struct DeferredCall {
    pub(crate) op: OpId,
    pub(crate) args: Vec<LazyValue>,
    pub(crate) order: Option<Order>,
    pub(crate) place: Span,
}

impl Issue for Issuer {
    fn needs(&self, op: OpId) -> Vec<Need> {
        self.operations[op.index()].needs.clone()
    }

    fn issue(&self, raw: &RawCall<'_>) -> RawAnswer {
        let program = Program(
            self.program
                .upgrade()
                .expect("a running request owns its program"),
        );
        let Some(operation) = &self.operations[raw.op().index()].implementation else {
            if let Some(deferred) = &program.0.deferred {
                deferred
                    .lock()
                    .expect("the deferred call table did not panic")
                    .insert(
                        raw.id(),
                        DeferredCall {
                            op: raw.op(),
                            args: raw.args().to_vec(),
                            order: raw.order(),
                            place: raw.place(),
                        },
                    );
            }
            return RawAnswer::Pending(gcsl2_runtime::Pending::new().0);
        };
        let call = Call::new(&program, raw);
        operation.call(&call).into_raw(&program, raw.place())
    }
}
