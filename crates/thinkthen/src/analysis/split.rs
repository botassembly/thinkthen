//! Deterministic partitions of reviewed cases.
use super::{id_key, invalid};
use crate::{Error, RecordId};
use std::collections::{BTreeMap, BTreeSet};

/// Assignment of reviewed cases to training and held-out parts.
#[derive(Debug)]
pub(crate) struct Split {
    /// Explicit held-out IDs. Otherwise a fifth of the groups are held out.
    pub(crate) held_out: Option<Vec<RecordId>>,
    /// Seed used for random assignment and paired resampling.
    pub(crate) seed: u64,
    /// Optional group value for each reviewed case. Equal values stay together.
    pub(crate) groups: Option<Vec<(RecordId, serde_json::Value)>>,
    /// The fewest scored groups on which a gain is judged; [`super::MIN_GROUPS`] by default.
    pub(crate) min_groups: usize,
}

impl Default for Split {
    fn default() -> Self {
        Self {
            held_out: None,
            seed: 0,
            groups: None,
            min_groups: super::MIN_GROUPS,
        }
    }
}

pub(super) type Groups<'a> = Vec<Vec<&'a str>>;

impl Split {
    pub(super) fn partition<'a>(
        &self,
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<(Groups<'a>, Groups<'a>), Error> {
        let mut groups = self.grouped(ids)?;
        let mut rng = Random(self.seed);
        for end in (1..groups.len()).rev() {
            groups.swap(end, rng.index(end + 1));
        }
        let (training, held_out) = if let Some(held_out) = &self.held_out {
            let mut selected = BTreeSet::new();
            for id in held_out {
                if !selected.insert(id_key(id)?) {
                    return Err(invalid("held-out IDs must be unique"));
                }
            }
            let (mut training, mut held_out) = (Vec::new(), Vec::new());
            for group in groups {
                let count = group.iter().filter(|id| selected.remove(**id)).count();
                if count == 0 {
                    training.push(group);
                } else if count == group.len() {
                    held_out.push(group);
                } else {
                    return Err(invalid("a group spans training and held-out parts"));
                }
            }
            if !selected.is_empty() {
                return Err(invalid("a held-out ID is absent from the reviewed cases"));
            }
            (training, held_out)
        } else {
            let held_out = groups.split_off(groups.len() - groups.len().div_ceil(5));
            (groups, held_out)
        };
        if training.is_empty() || held_out.is_empty() {
            return Err(invalid(
                "training and held-out parts must both have reviewed cases",
            ));
        }
        Ok((training, held_out))
    }

    fn grouped<'a>(&self, ids: impl Iterator<Item = &'a str>) -> Result<Groups<'a>, Error> {
        let Some(values) = &self.groups else {
            return Ok(ids.map(|id| vec![id]).collect());
        };
        let values = values
            .iter()
            .map(|(id, value)| Ok((id_key(id)?, value.to_string())))
            .collect::<Result<BTreeMap<_, _>, Error>>()?;
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for id in ids {
            let group = values
                .get(id)
                .ok_or_else(|| invalid("a reviewed case has no saved group value"))?;
            groups.entry(group).or_default().push(id);
        }
        Ok(groups.into_values().collect())
    }
}

pub(super) struct Random(pub(super) u64);

impl Random {
    pub(super) fn index(&mut self, length: usize) -> usize {
        // SplitMix64 keeps splits stable across runs and platforms.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((bits ^ (bits >> 31)) % length as u64) as usize
    }
}
