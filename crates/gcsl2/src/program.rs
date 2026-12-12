//! Loading a program and binding its operations.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use gcsl2_check::{ExternKind, HostDeclaration};
use gcsl2_runtime::ir::OpId;
use gcsl2_runtime::{CodeIdentities, Graph, HostData, Issue, LazyValue, RawAnswer, RawCall};

use crate::request::{Answer, Call, Fulfil, Handle, Pending, Request, Want};
use crate::session::{FileChecked, FileRequest};
use crate::{
    Diagnostic, FileId, Files, HostType, IntoOperation, Jobs, MarkId, Mismatch, Need,
    OperationSignature, Options, Order, RtType, Session, SourceMap, Span, Value,
};

/// What the caller can ask of a linked program. The two one-shot modes
/// have only the standard callbacks. Only the command prints the result.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunMode {
    Host,
    Standard,
    Command,
}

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
    standard: BTreeMap<String, Binding>,
    defaults: Option<crate::standard::Defaults>,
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

    /// Starts with the standard streams, reading EOF and writing to process
    /// stdout and stderr. Use [`Self::system`] for the command's host access.
    pub fn standard() -> Self {
        Self::standard_with_writers(std::io::stdout(), std::io::stderr())
    }

    /// Starts with the standard operations, writing to the supplied streams.
    /// Each operation flushes its stream before it returns.
    pub fn standard_with_writers(
        stdout: impl std::io::Write + Send + 'static,
        stderr: impl std::io::Write + Send + 'static,
    ) -> Self {
        Self::standard_with_streams(std::io::empty(), stdout, stderr)
    }

    /// Starts with the supplied streams, without access to the system.
    pub fn standard_with_streams(
        stdin: impl std::io::BufRead + Send + 'static,
        stdout: impl std::io::Write + Send + 'static,
        stderr: impl std::io::Write + Send + 'static,
    ) -> Self {
        Self {
            defaults: Some(crate::standard::Defaults::streams(stdin, stdout, stderr)),
            ..Self::new()
        }
    }

    /// Grants the same system access as the command. Use only with trusted code.
    /// Pass the script's arguments without the script name.
    pub fn system(arguments: Vec<String>) -> Self {
        Self {
            defaults: Some(crate::standard::Defaults::System(arguments)),
            ..Self::new()
        }
    }

    // Activate only the standard modules this program loaded. Keep user
    // overrides separate so an unused override still gets checked.
    fn activate(&mut self, declarations: &[HostDeclaration]) {
        if let Some(defaults) = self.defaults.take() {
            self.standard = defaults.bind(declarations).entries;
            if !self.entries.is_empty() {
                self.standard
                    .retain(|name, _| !self.entries.contains_key(name));
            }
        }
    }

    fn binding(&self, declaration: &HostDeclaration) -> Option<&Binding> {
        let name = declaration.name.as_ref();
        if let Some(binding) = self.entries.get(name) {
            return Some(binding);
        }
        self.standard.get(name).filter(|binding| {
            (declaration.standard_module || declaration.standard_prelude)
                && declaration.kind == Some(binding.kind())
        })
    }

    /// Leaves unbound operations waiting, with the prelude's `debug` passing
    /// its argument through silently.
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

    /// Binds a typed Rust function by its `module:name`.
    pub fn function<Args>(&mut self, name: &str, function: impl IntoOperation<Args>) -> &mut Self {
        self.operation(name, function.into_operation())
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

    /// A signature to verify when the program loads. Raw operations
    /// can leave this to the runtime's answer checks.
    fn signature(&self) -> Option<OperationSignature> {
        None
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
    pub(crate) paths: Arc<HashMap<FileId, PathBuf>>,
    pub(crate) library_files: Vec<FileId>,
    pub(crate) library_trace: bool,
    pub(crate) root_type: RtType,
    pub(crate) identities: Mutex<CodeIdentities>,
    extern_types: HashMap<MarkId, TypeId>,
    types: HostTypes,
}

/// The program's types that a host's [`HostType`] names, when it loads.
#[derive(Default)]
pub(crate) struct HostTypes {
    declared: HashMap<Arc<str>, HostDeclaration>,
    external: HashMap<TypeId, Arc<str>>,
}

impl HostTypes {
    /// The runtime type of a named declaration.
    pub(crate) fn declared(&self, name: &str) -> Option<&RtType> {
        self.declared.get(name)?.ty.as_ref()
    }

    /// The runtime type `ty` stands for in this program: `None` if it is
    /// not to be checked when the program loads. As a result, `giving`,
    /// a type that holds [`HostType::Unchecked`] is not checked; as an
    /// argument, that part accepts anything.
    pub(crate) fn resolve(&self, ty: &HostType, giving: bool) -> Result<Option<RtType>, Mismatch> {
        if giving && ty.unchecked() {
            return Ok(None);
        }
        let part = |ty: &HostType| -> Result<Arc<RtType>, Mismatch> {
            Ok(Arc::new(self.resolve(ty, giving)?.unwrap_or(RtType::Any)))
        };
        Ok(Some(match ty {
            HostType::Unchecked | HostType::Any => RtType::Any,
            HostType::None => RtType::None,
            HostType::Bool => RtType::Bool,
            HostType::Int => RtType::Int,
            HostType::Float => RtType::Float,
            HostType::String => RtType::String,
            HostType::Bytes => RtType::Bytes,
            HostType::Callable => RtType::AnyCallable,
            HostType::Never => RtType::Never,
            HostType::Empty => RtType::Object(Arc::new(gcsl2_runtime::types::RtObject {
                fields: Vec::new(),
                rests: Vec::new(),
            })),
            HostType::List(item) => RtType::List(part(item)?),
            HostType::Optional(item) => RtType::union([(*part(item)?).clone(), RtType::None]),
            // A map a binding accepts takes string keys; one it gives is an
            // object whose fields are each of the type.
            HostType::StringMap(item) if giving => {
                RtType::Object(Arc::new(gcsl2_runtime::types::RtObject {
                    fields: Vec::new(),
                    rests: vec![(RtType::String, (*part(item)?).clone())],
                }))
            }
            HostType::StringMap(item) => RtType::StringMap(part(item)?),
            HostType::Extern { rust, name } => self
                .external
                .get(rust)
                .and_then(|declared| self.declared(declared))
                .cloned()
                .ok_or_else(|| {
                    Mismatch::new(format!(
                        "no extern type is bound for the Rust type `{name}`"
                    ))
                })?,
            HostType::Declared(name) => self
                .declared(name)
                .cloned()
                .ok_or_else(|| Mismatch::new(format!("unknown type `{name}`")))?,
        }))
    }
}

/// Why a host value cannot be made in this program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MakeError {
    /// The name does not denote a constructible distinct type or member.
    UnknownType(String),
    /// The declaration permits construction only in its own directory.
    Sealed(String),
    /// The supplied payload does not have the declaration's type.
    Payload(String),
    /// The Rust data type does not have an extern binding.
    UnboundExtern,
    /// The value contains data that cannot enter this program as a raw value.
    ForeignValue,
}

impl std::fmt::Display for MakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownType(name) => write!(f, "`{name}` does not name a constructible type"),
            Self::Sealed(name) => write!(f, "`{name}` is sealed"),
            Self::Payload(name) => write!(f, "the payload does not fit `{name}`"),
            Self::UnboundExtern => f.write_str("the Rust data type has no extern binding"),
            Self::ForeignValue => f.write_str("the value cannot be given to this program"),
        }
    }
}

impl std::error::Error for MakeError {}

impl Program {
    /// Loads a file with the files it can see and the modules it imports.
    ///
    /// # Errors
    ///
    /// If the entry file cannot be read.
    pub fn load_file(load: Load<'_>, path: &Path) -> std::io::Result<Loaded> {
        Self::file(load, &mut SourceMap::new(), path)
    }

    /// Loads a standalone file from text. Relative imports start at the
    /// directory in `name`.
    pub fn load_text(load: Load<'_>, name: &str, text: &str) -> Loaded {
        Self::text(load, &mut SourceMap::new(), name, text, RunMode::Host)
    }

    pub(crate) fn file(
        load: Load<'_>,
        sources: &mut SourceMap,
        path: &Path,
    ) -> std::io::Result<Loaded> {
        Self::file_then(load, sources, path, RunMode::Host, std::convert::identity)
    }

    /// Lets a one-shot run evaluate while the checked request and its
    /// session still live, as when checking and evaluation ran in one scope.
    pub(crate) fn file_then<T>(
        load: Load<'_>,
        sources: &mut SourceMap,
        path: &Path,
        mode: RunMode,
        finish: impl FnOnce(Loaded) -> T,
    ) -> std::io::Result<T> {
        let mut session = Session::one_request(load.files, &load.options, sources, mode);
        let checked = session.file_checked(load.jobs, path, FileRequest::Run(load.module_name));
        session.add_files(sources);
        let mut checked = checked?;
        let request = checked._request.take();
        let loaded = Self::from_checked(
            checked,
            sources,
            &session,
            load.bindings,
            load.options.library_trace,
        );
        let result = finish(loaded);
        drop((request, session));
        Ok(result)
    }

    pub(crate) fn text(
        load: Load<'_>,
        sources: &mut SourceMap,
        name: &str,
        text: &str,
        mode: RunMode,
    ) -> Loaded {
        let mut session = Session::one_request(load.files, &load.options, sources, mode);
        let checked = session.text_checked(load.jobs, name, text, load.module_name);
        session.add_files(sources);
        Self::from_checked(
            checked,
            sources,
            &session,
            load.bindings,
            load.options.library_trace,
        )
    }

    fn from_checked(
        mut checked: FileChecked,
        sources: &SourceMap,
        session: &Session,
        mut bindings: Bindings,
        library_trace: bool,
    ) -> Loaded {
        let sources = Arc::new(sources.clone());
        let paths = Arc::new(session.paths());
        let library_files = session.library_files();
        let mut program = None;
        if let Some(mut ir) = checked.program.take()
            && !checked.diagnostics.iter().any(Diagnostic::is_error)
        {
            bindings.activate(&checked.host_declarations);
            let types = host_types(&checked, &bindings);
            let operations =
                bind_operations(&mut checked, &bindings, &mut ir, &types, &library_files);
            // So that a failure in the library is reported at the author's
            // call it arose in, even once the call has returned.
            ir.set_library_files(&library_files);
            ir.set_inspection_sources(&sources, &paths);
            let ir = Arc::new(ir);
            if !checked.diagnostics.iter().any(Diagnostic::is_error) {
                program = Some(Self(Arc::new_cyclic(|this| {
                    let issue = Arc::new(Issuer {
                        program: this.clone(),
                        operations,
                        defer: bindings.defer,
                        record: bindings.record,
                    });
                    let graph = Graph::with_operations(ir.clone(), issue);
                    let extern_types = checked
                        .host_declarations
                        .into_iter()
                        .filter_map(|decl| {
                            let Binding::Type(ty) = bindings.binding(&decl)? else {
                                return None;
                            };
                            Some((decl.mark?, *ty))
                        })
                        .collect();
                    ProgramData {
                        graph: Arc::new(graph),
                        root_type: checked.root_type,
                        paths,
                        library_files,
                        library_trace,
                        sources: sources.clone(),
                        identities: Mutex::new(CodeIdentities::new(ir)),
                        extern_types,
                        types,
                    }
                })));
                if let Some(loaded) = &program
                    && let Err(error) = loaded.0.graph.validate_properties()
                {
                    checked.diagnostics.push(error.to_diagnostic());
                    program = None;
                }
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
        self.0.graph.accepts_host_value(value, |value| {
            let data: &dyn std::any::Any = value.data().as_ref();
            self.0.extern_types.get(value.mark().id()) == Some(&data.type_id())
        })
    }

    /// The type declared for values that carry `mark`: by the mark itself,
    /// not the name it shows, which a value made by hand can get wrong.
    fn marked_type(&self, mark: &crate::MarkId) -> RtType {
        self.0
            .types
            .declared
            .values()
            .find(|declaration| declaration.mark.as_ref() == Some(mark))
            .and_then(|declaration| declaration.ty.clone())
            .unwrap_or(RtType::Any)
    }

    /// Makes a value of an unsealed distinct type or enum member.
    ///
    /// # Errors
    ///
    /// If the declaration is missing, sealed, or its payload has a different type.
    pub fn make(&self, name: &str, payload: Value) -> Result<Value, MakeError> {
        let declaration = self
            .0
            .types
            .declared
            .get(name)
            .filter(|decl| decl.kind != Some(ExternKind::Type))
            .ok_or_else(|| MakeError::UnknownType(name.to_owned()))?;
        if declaration.sealed {
            return Err(MakeError::Sealed(name.to_owned()));
        }
        let (Some(mark), Some(RtType::Named(ty))) = (&declaration.mark, &declaration.ty) else {
            return Err(MakeError::UnknownType(name.to_owned()));
        };
        let graph = &self.0.graph;
        if !self.accepts_raw(&payload)
            || !graph.check_value(payload.clone(), graph.program().payload(ty))
        {
            return Err(MakeError::Payload(name.to_owned()));
        }
        let mark = crate::Mark::new_checked_elsewhere(mark.clone(), declaration.name.clone());
        Ok(Value::Marked(Arc::new(
            crate::Marked::new_checked_elsewhere(mark, payload),
        )))
    }

    /// Wraps host data in the extern type bound to its Rust type.
    ///
    /// # Errors
    ///
    /// If the host did not bind this Rust type.
    pub fn wrap<T: HostData>(&self, data: Arc<T>) -> Result<Value, MakeError> {
        let types = &self.0.types;
        let name = types
            .external
            .get(&TypeId::of::<T>())
            .ok_or(MakeError::UnboundExtern)?;
        let declaration = &types.declared[name];
        let mark = crate::Mark::new_checked_elsewhere(
            declaration.mark.clone().ok_or(MakeError::UnboundExtern)?,
            name.clone(),
        );
        Ok(Value::Extern(crate::ExternValue::new_checked_elsewhere(
            mark, data,
        )))
    }

    /// Gives a host value a handle for use as a request argument.
    ///
    /// # Errors
    ///
    /// If the value contains data that cannot cross the raw host boundary.
    pub fn handle(&self, value: Value) -> Result<Handle, MakeError> {
        if !self.accepts_raw(&value) {
            return Err(MakeError::ForeignValue);
        }
        let ty = match &value {
            Value::Int(_) => RtType::Int,
            Value::Float(_) => RtType::Float,
            Value::Bool(_) => RtType::Bool,
            Value::String(_) => RtType::String,
            Value::Bytes(_) => RtType::Bytes,
            Value::None => RtType::None,
            Value::Range(_) | Value::SteppedRange(_) => RtType::Range,
            Value::Marked(marked) => self.marked_type(marked.mark().id()),
            Value::Extern(value) => self.marked_type(value.mark().id()),
            _ => RtType::Any,
        };
        Ok(self.wrap_value(value, ty))
    }
}

fn host_types(checked: &FileChecked, bindings: &Bindings) -> HostTypes {
    let mut types = HostTypes::default();
    for declaration in checked
        .host_declarations
        .iter()
        .filter(|decl| decl.ty.is_some())
    {
        types
            .declared
            .insert(declaration.name.clone(), declaration.clone());
        if declaration.kind == Some(ExternKind::Type)
            && let Some(Binding::Type(ty)) = bindings.binding(declaration)
        {
            types.external.insert(*ty, declaration.name.clone());
        }
    }
    types
}

struct BoundOperation {
    implementation: Option<Arc<dyn Operation>>,
    silent_debug: bool,
    needs: Vec<Need>,
    escaping: Box<[bool]>,
    callables: OnceLock<Arc<[CallableParameter]>>,
}

/// Only callable parameters need special access for a host. Their types
/// and receiver offsets are fixed when this operation is linked.
pub(crate) struct CallableParameter {
    pub(crate) index: usize,
    pub(crate) escaping: bool,
}

impl BoundOperation {
    /// Resolve aliases once per operation, and only for a call the host
    /// sees. An unused declaration needs no runtime type comparisons.
    fn callable_parameters(
        &self,
        program: &Program,
        params: &[RtType],
    ) -> &Arc<[CallableParameter]> {
        self.callables.get_or_init(|| {
            let ir = program.0.graph.program();
            let receivers = params.len().saturating_sub(self.escaping.len());
            let mut callables = Vec::new();
            for (index, ty) in params.iter().enumerate() {
                if ir.type_fits(ty, &RtType::AnyCallable) {
                    let escaping = index
                        .checked_sub(receivers)
                        .and_then(|i| self.escaping.get(i))
                        .copied()
                        .unwrap_or(false);
                    callables.push(CallableParameter { index, escaping });
                }
            }
            if callables.is_empty() {
                Arc::default()
            } else {
                callables.into()
            }
        })
    }
}

fn bind_operations(
    checked: &mut FileChecked,
    bindings: &Bindings,
    ir: &mut gcsl2_runtime::ir::Program,
    types: &HostTypes,
    library_files: &[FileId],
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
    let mut rust_types = std::collections::HashSet::new();
    for (name, binding) in bindings.entries.iter().chain(&bindings.standard) {
        let valid = name
            .split_once(':')
            .is_some_and(|(_, declaration)| !declaration.is_empty());
        let declarations: Vec<_> = by_name
            .get(name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(|declaration| bindings.binding(declaration).is_some())
            .collect();
        match declarations.as_slice() {
            _ if !valid => checked.diagnostics.push(Diagnostic::error(
                format!("the host's binding `{name}` needs a name of the form `module:name`"),
                entry,
            )),
            [] if bindings.standard.contains_key(name) => {}
            [] => checked.diagnostics.push(Diagnostic::warning(
                format!("the host's binding `{name}` names no declaration"),
                entry,
            )),
            [declaration] if declaration.builtin => checked.diagnostics.push(Diagnostic::error(
                format!("the host's binding `{name}` names a runtime primitive"),
                declaration.span,
            )),
            [declaration] if declaration.kind == Some(binding.kind()) => {
                if let Binding::Type(ty) = binding
                    && !rust_types.insert(*ty)
                {
                    checked.diagnostics.push(Diagnostic::error(
                        format!("the host binds the same Rust data type again as `{name}`"),
                        declaration.span,
                    ));
                }
            }
            [declaration] => checked.diagnostics.push(Diagnostic::error(
                format!("binding `{name}` has the wrong declaration kind"),
                declaration.span,
            )),
            declarations => checked.diagnostics.push(Diagnostic::error(
                format!("binding `{name}` names more than one declaration"),
                declarations[0].span,
            )),
        }
    }
    let binding_for = |span| {
        let declaration = by_span.get(&span)?;
        bindings.binding(declaration)
    };
    let silent_debug = |span| {
        by_span.get(&span).is_some_and(|declaration| {
            declaration.standard_prelude && declaration.name.as_ref() == crate::standard::DEBUG
        })
    };
    let mut diagnostics = Vec::new();
    if !bindings.defer {
        for used in &checked.externs {
            if used.kind == ExternKind::Fn
                && binding_for(used.declared).is_none()
                && !silent_debug(used.declared)
                // The bundled modules implement convenience methods in
                // terms of host operations. Importing the module alone
                // doesn't mean the program calls those methods.
                && !library_files.contains(&used.at.file)
            {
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
            if let Some(implementation) = &implementation {
                let resolved = implementation.signature().map(|signature| {
                    let params = signature
                        .params
                        .iter()
                        .map(|ty| types.resolve(ty, false))
                        .collect::<Result<Vec<_>, _>>()?;
                    let result = types.resolve(&signature.result, true)?;
                    let throws = types.resolve(&signature.throws, true)?;
                    Ok::<_, Mismatch>((signature, params, result, throws))
                });
                match resolved.transpose() {
                    Ok(Some((signature, params, result, throws))) => {
                        let fits = params.len() == operation.params.len()
                            && operation
                                .params
                                .iter()
                                .zip(&params)
                                .all(|(given, accepted)| {
                                    accepted
                                        .as_ref()
                                        .is_none_or(|accepted| ir.type_fits(given, accepted))
                                })
                            && result
                                .as_ref()
                                .is_none_or(|given| ir.type_fits(given, &operation.result))
                            && throws.as_ref().is_none_or(|given| {
                                ir.type_fits(given, &RtType::union(operation.throws.clone()))
                            });
                        if !fits {
                            diagnostics.push(
                                Diagnostic::error(
                                    format!(
                                        "the typed binding for `{}` does not fit its declaration",
                                        operation.name
                                    ),
                                    span,
                                )
                                .with_note(format!(
                                    "the Rust binding accepts {:?} and gives {:?}, throwing {:?}",
                                    signature.params, signature.result, signature.throws
                                )),
                            );
                        }
                    }
                    Err(mismatch) => diagnostics.push(
                        Diagnostic::error(
                            format!(
                                "the typed binding for `{}` cannot be checked",
                                operation.name
                            ),
                            span,
                        )
                        .with_note(mismatch.to_string()),
                    ),
                    Ok(None) => {}
                }
            }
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
                silent_debug: silent_debug(span),
                needs,
                escaping: by_span
                    .get(&span)
                    .filter(|d| d.escaping.contains(&true))
                    .map(|d| d.escaping.as_slice().into())
                    .unwrap_or_default(),
                callables: OnceLock::new(),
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
    defer: bool,
    record: bool,
}

enum DeferredArgs {
    One(gcsl2_runtime::RetainedValue),
    Many(Box<[gcsl2_runtime::RetainedValue]>),
}

pub(crate) struct DeferredCall {
    pub(crate) op: OpId,
    args: DeferredArgs,
    pub(crate) order: Option<Order>,
    pub(crate) place: Span,
    pub(crate) fulfil: Mutex<Option<Fulfil>>,
    pub(crate) callables: Arc<[CallableParameter]>,
    /// The lifetime of the call-only callables among its arguments: the
    /// record's, which goes when the call is answered or its pending
    /// result dropped (Jack's decision 3 on the review).
    pub(crate) scope: Option<Arc<()>>,
}

impl DeferredCall {
    pub(crate) fn args(&self) -> &[gcsl2_runtime::RetainedValue] {
        match &self.args {
            DeferredArgs::One(value) => std::slice::from_ref(value),
            DeferredArgs::Many(values) => values,
        }
    }
}

impl Issue for Issuer {
    fn needs(&self, op: OpId) -> Vec<Need> {
        self.operations[op.index()].needs.clone()
    }

    fn issue(&self, raw: &RawCall<'_>) -> RawAnswer {
        self.issue_typed(raw).0
    }

    fn issue_typed(&self, raw: &RawCall<'_>) -> (RawAnswer, Option<RtType>) {
        let program = Program(
            self.program
                .upgrade()
                .expect("a running request owns its program"),
        );
        let bound = &self.operations[raw.op().index()];
        let access = || {
            let params = bound.callable_parameters(&program, &raw.operation().params);
            let scope = params.iter().any(|p| !p.escaping).then(|| Arc::new(()));
            (params, scope)
        };
        let Some(operation) = &bound.implementation else {
            if bound.silent_debug {
                return (
                    RawAnswer::Handle(raw.args()[0].clone()),
                    raw.operation().params.first().cloned(),
                );
            }
            if !self.defer {
                let kind = gcsl2_runtime::ErrorKind::NoHost {
                    operation: raw.operation().name.clone(),
                };
                let error = gcsl2_runtime::EvalError::new(kind, raw.place());
                return (RawAnswer::Failure(error), None);
            }
            if self.record {
                let (pending, fulfil) = Pending::at(&program, raw.place());
                let (callables, scope) = access();
                pending.raw.attach(Arc::new(DeferredCall {
                    op: raw.op(),
                    args: match raw.args() {
                        [arg] => DeferredArgs::One(program.0.graph.retain(arg.clone())),
                        args => DeferredArgs::Many(
                            args.iter()
                                .cloned()
                                .map(|arg| program.0.graph.retain(arg))
                                .collect(),
                        ),
                    },
                    order: raw.order(),
                    place: raw.place(),
                    fulfil: Mutex::new(Some(fulfil)),
                    callables: callables.clone(),
                    scope,
                }));
                return (RawAnswer::Pending(pending.raw), None);
            }
            return (RawAnswer::Pending(gcsl2_runtime::Pending::new().0), None);
        };
        let (callables, scope) = access();
        let call = Call::new(&program, raw, callables, scope);
        let answer = operation.call(&call);
        let ty = match &answer {
            Answer::Handle(handle) => Some(handle.ty().clone()),
            _ => None,
        };
        (answer.into_raw(&program, raw.place()), ty)
    }
}
