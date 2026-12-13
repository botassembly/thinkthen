//! Paired resampling uses the same cases and group draws for both arms.
use super::Scores;
use super::fit::score_counts;
use super::split::Random;
use serde::Serialize;
use std::collections::BTreeMap;

/// Change in one held-out score, with a paired percentile interval.
#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema)]
pub(crate) struct Difference {
    /// Candidate score minus the current score.
    pub(crate) estimate: f64,
    /// Lower and upper bounds of the 95% bootstrap interval.
    pub(crate) interval_95: [f64; 2],
}

/// The fewest scored groups on which a gain is judged. The interval resamples
/// whole groups. Without a real gain, each group shows one at most half the
/// time, so below six groups a gain in every group comes by chance more often
/// than the interval's 2.5% lower tail allows: 2^-5 > 0.025 > 2^-6.
pub(crate) const MIN_GROUPS: usize = 6;

/// The recommendation when the scored part has too few groups to judge.
const TOO_FEW_GROUPS: &str = "too_few_groups";

/// Paired changes in accuracy and mean per-class accuracy.
#[derive(Debug, Clone, Copy, Serialize, schemars::JsonSchema)]
pub(crate) struct PairedGain {
    /// Ordinary accuracy difference.
    pub(crate) accuracy: Difference,
    /// Balanced accuracy difference.
    pub(crate) balanced_accuracy: Difference,
    /// Groups of scored cases the interval resamples.
    pub(crate) groups: usize,
}

impl PairedGain {
    /// `yes` when the balanced gain's interval lies above zero, `no` when it
    /// does not, and `too_few_groups` when fewer than `minimum` groups were
    /// scored, because then the interval cannot tell.
    pub(super) fn recommend(
        self,
        minimum: usize,
        yes: &'static str,
        no: &'static str,
    ) -> &'static str {
        let [lower, _] = self.balanced_accuracy.interval_95;
        if self.groups < minimum {
            TOO_FEW_GROUPS
        } else if self.balanced_accuracy.estimate > 0.0 && lower > 0.0 {
            yes
        } else {
            no
        }
    }
}

pub(super) fn paired<K: Ord>(groups: Vec<Vec<(K, bool, bool)>>, seed: u64) -> PairedGain {
    let mut classes = BTreeMap::new();
    let groups = groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(|group| {
            let mut counts = BTreeMap::<_, (i64, usize)>::new();
            for (class, current, candidate) in group {
                let next = classes.len();
                let index = *classes.entry(class).or_insert(next);
                let entry = counts.entry(index).or_default();
                entry.0 += i64::from(candidate) - i64::from(current);
                entry.1 += 1;
            }
            counts.into_iter().collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut counts = vec![(0, 0); classes.len()];
    let estimate = draw(&mut counts, groups.iter());
    let mut rng = Random(seed);
    let mut accuracy = Vec::new();
    let mut balanced = Vec::new();
    for _ in 0..1_000 {
        let sample = draw(
            &mut counts,
            (0..groups.len()).filter_map(|_| groups.get(rng.index(groups.len()))),
        );
        accuracy.push(sample.accuracy);
        balanced.push(sample.balanced_accuracy);
    }
    PairedGain {
        accuracy: interval(estimate.accuracy, accuracy),
        balanced_accuracy: interval(estimate.balanced_accuracy, balanced),
        groups: groups.len(),
    }
}

type Group = Vec<(usize, (i64, usize))>;

fn draw<'a>(counts: &mut [(i64, usize)], groups: impl Iterator<Item = &'a Group>) -> Scores {
    counts.fill((0, 0));
    for group in groups {
        for &(class, (gain, total)) in group {
            if let Some(count) = counts.get_mut(class) {
                count.0 += gain;
                count.1 += total;
            }
        }
    }
    score_counts(counts.iter().copied())
}

fn interval(estimate: f64, mut samples: Vec<f64>) -> Difference {
    samples.sort_unstable_by(f64::total_cmp);
    let last = samples.len().saturating_sub(1);
    let percentile = |per_mille| {
        samples
            .get(last * per_mille / 1_000)
            .copied()
            .unwrap_or(estimate)
    };
    Difference {
        estimate,
        interval_95: [percentile(25), percentile(975)],
    }
}
