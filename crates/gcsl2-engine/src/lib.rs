//! Questions with remembered answers: what GCSL 2's front end is built on.
//!
//! The front end is organized as **questions**. Reading a file, parsing it,
//! working out what a directory declares, and checking a definition are
//! each a question, whose **answer** is computed when something first asks
//! for it, at most once, and then remembered and shared. A host loads a
//! program once and then makes many requests into it, each on a thread of
//! its own choosing, at the same time: whichever thread first needs an
//! answer computes it, and a thread that needs it meanwhile waits for it.
//! There is no phase in which the front end runs on its own before the host
//! takes over.
//!
//! This crate is the mechanism, and knows nothing of GCSL. The questions
//! themselves are defined where their work is done: reading and parsing in
//! the `gcsl2` crate, and, from step 2, checking in `gcsl2-check`. The plan
//! for step 2 is in `docs/design/checker-on-the-engine.md`.
//!
//! # What it provides
//!
//! - An answer computed on demand, at most once, and shared between
//!   threads.
//! - A thread that needs an answer another thread is computing waits for it.
//! - A cycle, where an answer needs itself, found and given to the code
//!   that asked as an ordinary answer, never a deadlock or a panic, whether
//!   the cycle stays on one thread or runs across several.
//! - Each answer records which answers it used, so that a changed input
//!   invalidates only what depended on it.
//! - Inputs that can be replaced, such as a file's contents, so that an
//!   editor's unsaved text, or a file changed on disk, can be given without
//!   computing everything again.
//! - No thread started by the language. A host can give a way to run
//!   [`Jobs`] on its own threads, for a request that needs many answers at
//!   once.
//!
//! # Questions, answers and inputs
//!
//! A [`Question`] is a small value that names what is asked, such as "the
//! syntax tree of file 12": its key. It says how its answer is computed,
//! from the environment the engine was made with and from the answers to
//! other questions, which it asks through a [`Cx`]. Asking through the `Cx`
//! is what records the dependency, so a computation must get everything it
//! uses that can change either by asking, or from its own key.
//!
//! An [`Input`] is a question whose answer comes from outside: its
//! computation reads the host, as reading a file's text does, and records
//! no dependencies. An input's answer can be replaced, with
//! [`Engine::set`], or forgotten, with [`Engine::invalidate`], so that it is
//! read again the next time it is asked for. Both take the engine mutably,
//! so no request can be running while an input changes: see "What it does
//! not do yet".
//!
//! Answers are cloned out of the engine, so an answer that is large is an
//! [`Arc`](std::sync::Arc) or holds one.
//!
//! # Revisions and dependencies
//!
//! The engine counts **revisions**. Each change to an input starts a new
//! one. Each remembered answer keeps the answers it asked for, in the order
//! it asked, the revision it was last known to be right in, and the
//! revision it last changed in.
//!
//! An answer asked for in a later revision than it was last known to be
//! right in is checked before it is used. Each answer it depends on is
//! brought up to date in turn, which checks it the same way. If none of
//! them has changed since, the answer is still right, and is not computed
//! again. If one has, the answer is computed again. A new answer that is
//! the same as the old one, as [`Question::same`] says, keeps the revision
//! the old one changed in, so that what depends on it is not computed again
//! either: an edit that changes a file's text without changing its
//! declarations need not recheck the files that import it. This is the
//! scheme rust-analyzer's `salsa` calls "red-green".
//!
//! An input read from the host has no dependencies, so once read it stays
//! right until it is replaced or invalidated.
//!
//! # Threads
//!
//! The engine never starts a thread. Every computation runs on the thread
//! that asked for it, or on a thread a host's [`Jobs`] gives.
//!
//! **Runners.** Each question asked from outside the engine, by
//! [`Engine::ask`], starts a runner: the chain of computations that answer
//! it on one thread, each asking the next. A runner has a stack of the
//! questions it is computing.
//!
//! **Waiting.** An answer that is not known is claimed by the first runner
//! that needs it, which computes it. Another runner that needs it while it
//! is being computed waits, blocking its thread, until it is known, and
//! then uses it. Each answer is computed once however many threads ask for
//! it.
//!
//! **Jobs.** A request that needs many answers at once, such as every file
//! of a module parsed, gives them to [`Engine::ask_all`], which hands them
//! to the host's [`Jobs`] as a set of jobs, one runner each, to run on its
//! threads. Without a host's jobs, [`Sequential`] runs them one after
//! another on the calling thread. The calling thread waits for the jobs to
//! finish, so `ask_all` is for requests, outside any computation: a [`Cx`]
//! cannot run jobs. A computation that handed out jobs and waited for them
//! could be asked for by one of them, a cycle through a wait that the
//! engine cannot see; if one ever needs to, the jobs' runners must be
//! recorded as waited on by the computation's, which the cycle search
//! below can then follow.
//!
//! # Waiting for another thread, and waiting for the host
//!
//! A thread waiting a moment for another to finish parsing a file or
//! checking a definition is fine. A thread waiting for work a host is doing
//! is not, since that can take minutes, and the host's threads are the
//! host's. The engine keeps the two apart by what a question may do:
//!
//! - **A question's computation is the front end's own work.** It parses,
//!   declares and checks. It reads the host only through inputs, and an
//!   input reads only what a host can give at once: a file's text, a
//!   directory's entries, where a module it already has is. So a runner
//!   waiting for another runner waits only for work bounded by the
//!   program's size, never for the host.
//! - **Work that can wait for the host is never a question.** Running an
//!   effect, fetching a library, and evaluating code that may do either
//!   are evaluations, which the runtime represents as values that can be
//!   pending, and which give control back to the host rather than block a
//!   thread. When the front end needs the result of such work, as listing
//!   a module's definitions by evaluating its files will once effects
//!   exist, the request that needs it evaluates it outside the engine, and
//!   gives the engine the result as an input. A question then reads that
//!   input, which is known, or reports that it is not known yet; it never
//!   waits for it.
//!
//! So the engine only ever blocks a thread on the engine's own
//! computations, and a host's thread is never tied up behind a host's
//! work.
//!
//! # Cycles
//!
//! A cycle is a question whose computation, directly or through others,
//! asks for itself. It is found when it is about to close, and never
//! becomes a deadlock:
//!
//! - **On one thread,** the question asked for is already on the asking
//!   runner's stack.
//! - **Across threads,** the question asked for is being computed by
//!   another runner, which is waiting for an answer that a third is
//!   computing, and so on, until one is being computed by the asking
//!   runner. Every runner that waits records what it waits for, so before
//!   blocking, the asking runner follows those records, and finds the
//!   cycle instead of blocking.
//!
//! The questions **in the cycle** are those being computed along it: on
//! each runner it passes through, the question it entered by and every
//! question that runner computed since. Every one of them gets the answer
//! its [`Question::recover`] gives for the cycle, in place of the one its
//! computation gives, and the question whose asking closed the cycle is
//! given that answer at once. Which runner closes a cycle across threads
//! depends on timing, but which questions are in it depends only on what
//! each computation asks for. Since every question in it gets its
//! recovery answer, whoever closes it, the answers are the same on every
//! run, as the diagnostics then are. A recovery answer has the
//! dependencies its computation recorded, so it is recomputed as any other
//! answer is when one of them changes.
//!
//! [`Cycle`] lists the questions in a cycle, starting, for stability,
//! with the one whose key is shown first in order. A question's recovery
//! reports the cycle if it is the first of them, or the first of its own
//! kind, so that it is reported once.
//!
//! A cycle is an error in what the program says, such as a type that is
//! defined as itself. Some things the front end works out need a fixed
//! point instead, as the names a directory shares do when two directories
//! each `export *` from the other. The engine does not iterate: such a
//! thing is one question over the whole strongly connected component,
//! which finds the component from questions that cannot cycle, and
//! iterates inside its own computation. See the plan for step 2.
//!
//! # Panics
//!
//! The front end's computations should not panic. If one does, the answer
//! it was computing is forgotten, and each runner waiting for it is woken
//! and computes it itself, so that the panic is repeated where it can be
//! seen rather than leaving threads waiting forever.
//!
//! # What it does not do yet
//!
//! - **Cancellation.** Changing an input takes the engine mutably, so a
//!   host must finish or abandon its requests first. A language server
//!   will want an edit to stop the requests it makes stale. That can be
//!   added by having [`Cx::ask`] return early once a change is pending,
//!   with the computation giving up its partial answer; salsa does it by
//!   unwinding, which this engine avoids.
//! - **Forgetting answers** that are no longer needed, to bound memory in
//!   a long-running host.
//! - **Persistence.** A build and a language server will share a cache on
//!   disk, keyed by a hash of each file's contents. The parse of a file is
//!   a function of its text alone except that its diagnostics name the
//!   file; they will need to name it relative to the answer for that to
//!   work.
//!
//! # The unit of each answer
//!
//! A question's key decides how much one answer covers, and so how much is
//! recomputed when something changes and how finely threads share work.
//! For the whole front end:
//!
//! | Answer | Unit | Why |
//! |---|---|---|
//! | A file's text | a file | It is what an editor or the disk changes. |
//! | A directory's entries | a directory | It is what the disk lists. |
//! | Parsing | a file | Each file parses alone, and files are small enough that parsing one again is cheap. |
//! | Every file of a module | a directory, and the directories below it | For listing a module's definitions. |
//! | What a directory declares itself | a directory | It is a scope, and depends only on its files' syntax, so it cannot cycle. |
//! | What a directory shares, with its exports | the strongly connected component of directories that `export *` from each other | It is a fixed point across directories. |
//! | What a top-level binding, `impl` or type means | one declaration | So that types inferred across directories in both directions are not a cycle. |
//! | A definition's written signature | one definition | Calls need only this, so mutual recursion with written types is no cycle. |
//! | A definition's body, checked, and its inferred type | one definition | Only real recursion through inferred types is a cycle. |
//! | The errors a definition can throw | the strongly connected component of the call graph | Calls in a circle share their errors, a fixed point. |
//!
//! A directory is too coarse a unit for checking. If directory `a` reads a
//! value of `b` whose type is inferred from another value of `a`, checking
//! `a` would need checking `b`, which would need checking `a`: a cycle
//! between directories where no value depends on itself, which across two
//! threads is a deadlock unless it is found, and, found, is a false error.
//! With one declaration as the unit, a cycle is one only if a value really
//! depends on itself.
//!
//! # Why this engine, and not `salsa`
//!
//! `salsa`, which rust-analyzer is built on, provides memoized queries,
//! dependency tracking, parallel use and cycle handling. Version 0.28.7, the
//! current one, was tried against this workspace's constraints:
//!
//! - **It works with them, mostly.** Its macros compile in a crate that
//!   forbids `unsafe`, and a `rowan` green tree can be a query's result.
//!   Results must implement its `SalsaValue` trait and, unless opted out,
//!   `Eq`. It does not start threads.
//! - **Its waiting cannot tell the front end's work from the host's.** A
//!   thread that asks for a query another thread is computing blocks, by
//!   operating-system thread. Nothing marks a query as one that may wait
//!   for the host, so the rule above would be ours to keep anyway, with no
//!   help from the library.
//! - **It cancels by unwinding.** Changing an input while other handles
//!   compute makes their next query call panic with a `Cancelled` payload,
//!   which a host must catch. Every computation must be safe to unwind
//!   through. This workspace avoids panics as control flow.
//! - **A cycle panics unless every query in it opts in** to fixed-point
//!   iteration or a fallback value. Its fixed-point iteration is the more
//!   capable part, which the exports of directories could use, but this
//!   design puts fixed points inside one question, deliberately.
//! - **Its interface is unstable.** It is at 0.28 and changes in breaking
//!   ways between minor versions: the derive this design was first tried
//!   with, `Update`, is now `SalsaValue`. rust-analyzer pins it. It brings
//!   about 45 crates, including `rayon` by default.
//! - **What it would save is small.** The engine here is a few hundred
//!   lines, its rules are this document, and every part of it can be read
//!   and tested in this workspace.
//!
//! In salsa's favor, which is why the choice should be revisited if the
//! engine grows: it is mature and tested under a model checker; it has
//! answer eviction, durability levels, and an experimental persistence
//! feature, each of which this engine will need some form of.
