//! Optional metadata about the closed set of types in a loaded program.

use std::collections::HashMap;

use super::Program;
use crate::types::{InspectedTrait, TypeDefKind};

#[derive(Clone, Debug, Default)]
pub(crate) struct InspectedTypes {
    pub(crate) inspect_sources: bool,
    pub(crate) locations: Option<super::signatures::Locations>,
    members: HashMap<u32, Vec<u32>>,
    traits: HashMap<u32, InspectedTrait>,
}

impl Program {
    /// Record explicit enum members in declaration order and the types of
    /// trait implementations. All indices are in the finished program's
    /// type table, independent of the order its fragments were linked.
    pub fn set_inspected_types(&mut self, members: Vec<u32>, traits: HashMap<u32, InspectedTrait>) {
        let mut types = InspectedTypes {
            inspect_sources: true,
            traits,
            ..InspectedTypes::default()
        };
        for index in members {
            let TypeDefKind::Member { family, .. } = self.type_def(index).kind else {
                unreachable!("the checker records enum members")
            };
            types.members.entry(family).or_default().push(index);
        }
        self.inspected_types = Some(Box::new(types));
    }

    /// Runtime tests and comparisons need the implementation heads of
    /// generic traits even when no code inspects enum members or sources.
    pub fn set_generic_traits(&mut self, traits: HashMap<u32, InspectedTrait>) {
        self.inspected_types.get_or_insert_default().traits = traits;
    }

    pub(crate) fn enum_members(&self, family: u32) -> &[u32] {
        self.inspected_types
            .as_ref()
            .and_then(|types| types.members.get(&family))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn inspected_trait(&self, index: u32) -> Option<&InspectedTrait> {
        self.inspected_types.as_ref()?.traits.get(&index)
    }
}
