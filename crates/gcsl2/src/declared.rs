//! What units declare, as questions with remembered answers: plan step 4
//! of `docs/design/checker-on-the-engine.md`.
//!
//! - [`Declared`]: what a unit's files declare at their top level, and
//!   the order their statements are checked in, from their syntax alone:
//!   see [`gcsl2_check::declarations`]. It depends only on the files'
//!   syntax trees, so it cannot cycle, and an edit to one file finds again
//!   only its own unit's.
//! - [`ExportEdges`]: what each `export` of a unit shares, and the unit
//!   each `export *` leads to, from its syntax and [`ImportTarget`]. It
//!   cannot cycle either.
//! - [`Shared`]: what a unit shares, its own names with what its
//!   `export`s add. A unit whose `export *`s lead nowhere needs only its
//!   own answers. Otherwise it finds the strongly connected component of
//!   `export *` it is in, from [`ExportEdges`], and asks
//!   [`ComponentShared`] of its least unit, which finds the fixed point
//!   for every unit of it at once. What a unit shares is defined without
//!   any order of work (see [`gcsl2_check::share`]), so a component gives
//!   the same as the whole program would.
//!
//! The loader gives each unit's answers to the checker with the unit, and
//! the checker reads them rather than working them out again. Questions
//! here name a unit by its [`UnitKey`] and find its files with
//! [`UnitFiles`], whose identifiers the loader has given before it asks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gcsl2_check::{Declarations, Export, Member, share};
use gcsl2_diagnostics::FileId;
use gcsl2_engine::{CutShort, Cx, Cycle, Question};
use gcsl2_syntax::Parse;

use crate::files::{Env, Parsed, computing};
use crate::units::{ImportSpec, ImportTarget, UnitFiles, UnitKey};

/// What the unit whose files are these, in its order, declares.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Declared(pub(crate) Arc<[FileId]>);

impl Question<Env> for Declared {
    type Answer = Arc<Declarations>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let parses = self
            .0
            .iter()
            .map(|file| cx.ask(&Parsed(*file)))
            .collect::<Result<Vec<_>, _>>()?;
        let files: Vec<(FileId, &Parse)> = self
            .0
            .iter()
            .copied()
            .zip(parses.iter().map(|parse| &**parse))
            .collect();
        Ok(Arc::new(gcsl2_check::declarations(&files)))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("what a unit declares asks only for its files' syntax")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// What the `export`s of a unit share, each in the order the unit's
/// statements are checked, with the unit each `export *` leads to.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ExportEdges(pub(crate) UnitKey);

impl Question<Env> for ExportEdges {
    type Answer = Arc<[Export<UnitKey>]>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let unit = cx.ask(&UnitFiles(self.0.clone()))?;
        let declared = cx.ask(&Declared(unit.ids()))?;
        if !declared.exports() {
            return Ok(Arc::from([]));
        }
        let parses = unit
            .files
            .iter()
            .map(|(file, _)| cx.ask(&Parsed(*file)))
            .collect::<Result<Vec<_>, _>>()?;
        let files: Vec<(FileId, &Parse)> = unit
            .files
            .iter()
            .map(|(file, _)| *file)
            .zip(parses.iter().map(|parse| &**parse))
            .collect();
        let mut edges = Vec::new();
        for (file, import) in gcsl2_check::exports_of(&files, &declared) {
            let path = unit
                .files
                .iter()
                .find_map(|(other, path)| (*other == file).then_some(path))
                .expect("an export is in a file of its unit");
            // Where its path leads, as the loader asked; a path that
            // interpolates, which it reported, leads nowhere.
            let target = match import.path().map(|path| ImportSpec::of(&path)) {
                Some(Ok(Some(spec))) => cx
                    .ask(&ImportTarget::new(unit.top.clone(), path, spec))?
                    .ok()
                    .map(|target| {
                        let directory = target.key.is_dir();
                        (target.key, directory)
                    }),
                _ => None,
            };
            edges.push(gcsl2_check::export_of(file, &import, target));
        }
        Ok(edges.into())
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("a unit's exports ask only for its syntax and where paths lead")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// The units the `export *`s of `edges` lead to.
fn star_targets(edges: &[Export<UnitKey>]) -> impl Iterator<Item = &UnitKey> {
    edges.iter().filter_map(|edge| match edge {
        Export::All(Some(target), _) => Some(target),
        _ => None,
    })
}

/// The strongly connected component of `export *` that the unit `root` is
/// in: every unit it reaches through them that reaches it back.
fn component(cx: &Cx<'_, Env>, root: &UnitKey) -> Result<BTreeSet<UnitKey>, CutShort> {
    // Every unit `root` reaches, and, for each, the units that lead to it.
    let mut reached: BTreeMap<UnitKey, Vec<UnitKey>> = BTreeMap::from([(root.clone(), Vec::new())]);
    let mut pending = vec![root.clone()];
    while let Some(unit) = pending.pop() {
        let edges = cx.ask(&ExportEdges(unit.clone()))?;
        for target in star_targets(&edges) {
            let from = reached.entry(target.clone()).or_insert_with(|| {
                pending.push(target.clone());
                Vec::new()
            });
            from.push(unit.clone());
        }
    }
    // Those of them that lead back to `root`.
    let mut members = BTreeSet::from([root.clone()]);
    let mut pending = vec![root.clone()];
    while let Some(unit) = pending.pop() {
        for from in &reached[&unit] {
            if members.insert(from.clone()) {
                pending.push(from.clone());
            }
        }
    }
    Ok(members)
}

/// What a unit shares: what its files declare, with what its `export`s
/// add. See [`gcsl2_check::share`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Shared(pub(crate) UnitKey);

impl Question<Env> for Shared {
    type Answer = Arc<gcsl2_check::Shared>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let edges = cx.ask(&ExportEdges(self.0.clone()))?;
        if star_targets(&edges).next().is_none() {
            // A unit of its own, which needs no other's.
            let unit = cx.ask(&UnitFiles(self.0.clone()))?;
            let declared = cx.ask(&Declared(unit.ids()))?;
            let member = Member {
                key: self.0.clone(),
                declarations: &declared,
                exports: &edges,
            };
            return Ok(Arc::new(share(&[member], &BTreeMap::new()).remove(0)));
        }
        let members = component(cx, &self.0)?;
        let least = members.first().expect("a unit is in its own component");
        let shared = cx.ask(&ComponentShared(least.clone()))?;
        Ok(shared[&self.0].clone())
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("what a unit shares asks only for what is outside its component")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// What each unit of a strongly connected component of `export *` shares,
/// named by its least unit, so that every unit of it asks the same
/// question. The fixed point is found inside its computation: the engine
/// does not iterate.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ComponentShared(pub(crate) UnitKey);

impl Question<Env> for ComponentShared {
    type Answer = Arc<BTreeMap<UnitKey, Arc<gcsl2_check::Shared>>>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let members = component(cx, &self.0)?;
        let mut found = Vec::new();
        let mut outside = BTreeMap::new();
        for unit in &members {
            let edges = cx.ask(&ExportEdges(unit.clone()))?;
            for target in star_targets(&edges) {
                if !members.contains(target) && !outside.contains_key(target) {
                    outside.insert(target.clone(), cx.ask(&Shared(target.clone()))?);
                }
            }
            let files = cx.ask(&UnitFiles(unit.clone()))?;
            found.push((cx.ask(&Declared(files.ids()))?, edges));
        }
        let group: Vec<Member<'_, UnitKey>> = members
            .iter()
            .zip(&found)
            .map(|(unit, (declared, edges))| Member {
                key: unit.clone(),
                declarations: declared,
                exports: edges,
            })
            .collect();
        let shared = share(&group, &outside);
        Ok(Arc::new(
            members
                .into_iter()
                .zip(shared.into_iter().map(Arc::new))
                .collect(),
        ))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("a component asks only for what is outside it")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}
