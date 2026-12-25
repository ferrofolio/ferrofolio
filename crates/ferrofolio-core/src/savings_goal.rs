//! How the money on several accounts is shared out among savings goals.

use std::collections::{BTreeSet, VecDeque};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Priorities run from 1, filled first, to this one.
pub const LOWEST_PRIORITY: u8 = 5;

/// How goals of the same priority share the money of one account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum WeightingMode {
    /// In proportion to the goals' targets.
    #[default]
    ByTarget,
    /// By the weights set on the account.
    Custom,
}

/// An account goals can draw on.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    pub amount: Decimal,
    pub weighting: WeightingMode,
}

/// A goal's link to a [`Source`].
#[derive(Debug, Clone, Copy)]
pub struct Link {
    /// Index of the source.
    pub source: usize,
    /// Weight on that source, for [`WeightingMode::Custom`].
    pub weight: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct Goal {
    pub target: Decimal,
    /// 1 is filled first.
    pub priority: u8,
    /// In the order the goal prefers to use them.
    pub links: Vec<Link>,
}

/// What each goal gets from each of its links, in the same order.
///
/// Priorities are served one after the other. Within one, a goal uses its
/// links in order, and goals that meet on a source share it by weight. A goal
/// that is full leaves its share to the others. In the end no goal is short
/// of money that is left on some source only because of who was served where,
/// and full goals are on the sources they prefer as far as the others allow.
pub fn distribute(sources: &[Source], goals: &[Goal]) -> Vec<Vec<Decimal>> {
    let mut plan = Plan::new(sources, goals);
    let priorities: BTreeSet<u8> = goals.iter().map(|g| g.priority).collect();
    for priority in priorities {
        plan.fill(priority);
    }
    goals
        .iter()
        .zip(&plan.given)
        .map(|(goal, given)| goal.links.iter().map(|l| from_cents(given[l.source])).collect())
        .collect()
}

/// The shares of goals with these targets and weights in whole percent, which
/// add up to 100.
pub fn percentages(mode: WeightingMode, goals: &[(Decimal, Option<u8>)]) -> Vec<u8> {
    let goals: Vec<_> = goals.iter().map(|&(t, w)| (to_cents(t, MAX_AMOUNT), w)).collect();
    let shares = apportion(100, &relative_weights(mode, &goals));
    shares.into_iter().map(|p| p as u8).collect()
}

/// Sets one share to `value` percent; the others take what is left and keep
/// their ratio to each other.
pub fn rebalance(shares: &[u8], changed: usize, value: u8) -> Vec<u8> {
    let mut others: Vec<i128> = shares.iter().map(|&s| i128::from(s)).collect();
    if changed >= others.len() || others.len() == 1 {
        return shares.to_vec();
    }
    others.remove(changed);
    let value = value.min(100);
    let mut out = apportion(100 - i128::from(value), &others);
    out.insert(changed, i128::from(value));
    out.into_iter().map(|p| p as u8).collect()
}

/// Larger targets are cut off here. It is far above any real amount, yet the
/// product of target and account in cents, summed over many goals, still fits
/// an `i128`.
pub const MAX_AMOUNT: i64 = 100_000_000_000_000;

/// The same for an account, which may have to fill many goals.
const MAX_ON_ACCOUNT: i64 = 100 * MAX_AMOUNT;

/// Whole cents, rounded down.
fn to_cents(amount: Decimal, most: i64) -> i128 {
    let amount = amount.clamp(Decimal::ZERO, Decimal::from(most));
    (amount * Decimal::ONE_HUNDRED).trunc().mantissa()
}

fn from_cents(cents: i128) -> Decimal {
    Decimal::from_i128_with_scale(cents, 2).normalize()
}

/// How `goals`, given as target in cents and weight, share a source.
fn relative_weights(mode: WeightingMode, goals: &[(i128, Option<u8>)]) -> Vec<i128> {
    if mode == WeightingMode::Custom {
        let known: Vec<i128> = goals.iter().filter_map(|g| g.1).map(i128::from).collect();
        let sum: i128 = known.iter().sum();
        if sum > 0 {
            // Times the number of known weights, so their average stays whole.
            let n = known.len() as i128;
            return goals
                .iter()
                .map(|g| g.1.map_or(sum, |w| i128::from(w) * n))
                .collect();
        }
    }
    goals.iter().map(|g| g.0).collect()
}

/// Splits `total` in proportion to `weights` without losing a unit: rounding
/// residuals go to the largest fractions. Equal parts if all weights are zero.
fn apportion(total: i128, weights: &[i128]) -> Vec<i128> {
    let sum: i128 = weights.iter().sum();
    if sum == 0 {
        return match weights.len() {
            0 => Vec::new(),
            n => apportion(total, &vec![1; n]),
        };
    }
    let mut parts: Vec<i128> = weights.iter().map(|w| total * w / sum).collect();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(total * weights[i] % sum));
    let left = total - parts.iter().sum::<i128>();
    for i in order.into_iter().take(left as usize) {
        parts[i] += 1;
    }
    parts
}

/// Like [`apportion`], but nobody gets more than they need; what one leaves
/// goes to the others.
fn share_out(available: i128, needs: &[i128], weights: &[i128]) -> Vec<i128> {
    let mut out = vec![0; needs.len()];
    let mut open: Vec<usize> = (0..needs.len()).filter(|&i| needs[i] > 0).collect();
    let mut pool = available.min(needs.iter().sum());
    while !open.is_empty() && pool > 0 {
        let parts = apportion(pool, &open.iter().map(|&i| weights[i]).collect::<Vec<_>>());
        let full: Vec<usize> = open
            .iter()
            .zip(&parts)
            .filter(|&(&i, &part)| part >= needs[i])
            .map(|(&i, _)| i)
            .collect();
        if full.is_empty() {
            for (&i, part) in open.iter().zip(parts) {
                out[i] = part;
            }
            break;
        }
        for &i in &full {
            out[i] = needs[i];
            pool -= needs[i];
        }
        open.retain(|i| !full.contains(i));
    }
    out
}

/// A goal's money going from one source to another.
#[derive(Clone, Copy)]
struct Move {
    goal: usize,
    from: usize,
    to: usize,
}

struct Plan<'a> {
    sources: &'a [Source],
    goals: &'a [Goal],
    /// Cents left on each source.
    free: Vec<i128>,
    /// Cents each goal still needs.
    need: Vec<i128>,
    /// Cents by goal and source.
    given: Vec<Vec<i128>>,
}

impl<'a> Plan<'a> {
    fn new(sources: &'a [Source], goals: &'a [Goal]) -> Self {
        Self {
            sources,
            goals,
            free: sources
                .iter()
                .map(|s| to_cents(s.amount, MAX_ON_ACCOUNT))
                .collect(),
            need: goals.iter().map(|g| to_cents(g.target, MAX_AMOUNT)).collect(),
            given: vec![vec![0; sources.len()]; goals.len()],
        }
    }

    fn link(&self, goal: usize, source: usize) -> Option<&'a Link> {
        self.goals[goal].links.iter().find(|l| l.source == source)
    }

    fn is_short_on(&self, goal: usize, source: usize) -> bool {
        self.need[goal] > 0 && self.link(goal, source).is_some()
    }

    fn fill(&mut self, priority: u8) {
        let level: Vec<usize> = (0..self.goals.len())
            .filter(|&g| self.goals[g].priority == priority)
            .collect();
        let mut waiting: Vec<usize> = (0..self.sources.len())
            .filter(|&s| level.iter().any(|&g| self.link(g, s).is_some()))
            .collect();
        while !waiting.is_empty() {
            // A source is ready once no goal still waits for one it prefers.
            let ready = waiting.iter().position(|&s| {
                level.iter().filter(|&&g| self.is_short_on(g, s)).all(|&g| {
                    let preferred = self.goals[g].links.iter().take_while(|l| l.source != s);
                    preferred.into_iter().all(|l| !waiting.contains(&l.source))
                })
            });
            let source = waiting.remove(ready.unwrap_or(0));
            self.give(source, &level);
        }
        // Goals of a higher priority only move if that is not enough.
        for movable in (1..=priority).rev() {
            while let Some(source) = self.make_room(&level, movable) {
                self.give(source, &level);
            }
        }
        self.settle();
    }

    /// Shares a source's free money among the goals of one priority.
    fn give(&mut self, source: usize, level: &[usize]) {
        let (goals, shares): (Vec<usize>, Vec<_>) = level
            .iter()
            .filter_map(|&g| {
                let target = to_cents(self.goals[g].target, MAX_AMOUNT);
                Some((g, (target, self.link(g, source)?.weight)))
            })
            .unzip();
        let weights = relative_weights(self.sources[source].weighting, &shares);
        let needs: Vec<i128> = goals.iter().map(|&g| self.need[g]).collect();
        let parts = share_out(self.free[source], &needs, &weights);
        for (g, part) in goals.into_iter().zip(parts) {
            self.given[g][source] += part;
            self.need[g] -= part;
            self.free[source] -= part;
        }
    }

    /// Moves up to `limit` along a chain, as much as every goal in it has to
    /// move, and returns how much that was.
    fn apply(&mut self, chain: &[Move], limit: i128) -> i128 {
        let amount = chain
            .iter()
            .map(|m| self.given[m.goal][m.from])
            .fold(limit, i128::min);
        for m in chain {
            self.given[m.goal][m.from] -= amount;
            self.given[m.goal][m.to] += amount;
        }
        amount
    }

    /// Moves goals to the sources they prefer, into free money there or by
    /// changing places with each other. Every goal keeps its amount. A goal
    /// that is short stays: it needs all it can get anyway, and moving it
    /// would override the weights.
    ///
    /// Works like top trading cycles: each source sends its first goal to the
    /// best source that is still open, until that leads around in a circle or
    /// to free money that nobody holds a place on. Each round finishes a
    /// goal's part on a source or closes a source, so the number of rounds
    /// does not depend on the amounts.
    fn settle(&mut self) {
        let mut order: Vec<usize> = (0..self.goals.len()).filter(|&g| self.need[g] == 0).collect();
        order.sort_by_key(|&g| self.goals[g].priority);
        // What may still move. `given` fills up again with what is final.
        let mut open = vec![vec![0; self.sources.len()]; self.goals.len()];
        for &goal in &order {
            std::mem::swap(&mut open[goal], &mut self.given[goal]);
        }
        let first = |open: &[Vec<i128>], source: usize| order.iter().copied().find(|&g| open[g][source] > 0);
        while let Some(start) = (0..self.sources.len()).find(|&s| first(&open, s).is_some()) {
            let mut chain: Vec<Move> = Vec::new();
            let mut at = start;
            while let Some(goal) = first(&open, at) {
                let best = self.goals[goal]
                    .links
                    .iter()
                    .map(|l| l.source)
                    .find(|&s| self.free[s] > 0 || first(&open, s).is_some());
                let to = best.unwrap_or(at);
                chain.push(Move { goal, from: at, to });
                at = to;
                if let Some(begin) = chain.iter().position(|m| m.from == at) {
                    chain.drain(..begin);
                    break;
                }
            }
            let is_circle = chain[0].from == at;
            if !is_circle {
                chain.drain(..chain.len() - 1);
            }
            let limit = if is_circle { i128::MAX } else { self.free[at] };
            let amount = chain.iter().map(|m| open[m.goal][m.from]).fold(limit, i128::min);
            for m in &chain {
                open[m.goal][m.from] -= amount;
                self.given[m.goal][m.to] += amount;
            }
            if !is_circle {
                self.free[at] -= amount;
                self.free[chain[0].from] += amount;
            }
        }
    }

    /// Frees money on a source that a goal of `level` is short on, by moving
    /// goals from priority `movable` on to other sources they are linked to,
    /// and returns that source. Nobody loses anything. This follows the
    /// shortest chain of moves, like an augmenting path of a maximum flow, so
    /// a goal can end up on a source it likes less than another one that a
    /// goal of a lower priority is on.
    fn make_room(&mut self, level: &[usize], movable: u8) -> Option<usize> {
        // For each source reached: which goal can leave it, and where to.
        let mut moves: Vec<Option<(usize, usize)>> = vec![None; self.sources.len()];
        let mut queue: VecDeque<usize> = (0..self.sources.len()).filter(|&s| self.free[s] > 0).collect();
        let mut seen: Vec<bool> = self.free.iter().map(|&f| f > 0).collect();
        while let Some(source) = queue.pop_front() {
            let wanted: i128 = level
                .iter()
                .filter(|&&g| self.is_short_on(g, source))
                .map(|&g| self.need[g])
                .sum();
            if wanted > 0 {
                let mut chain = Vec::new();
                let mut at = source;
                while let Some((goal, to)) = moves[at] {
                    chain.push(Move { goal, from: at, to });
                    at = to;
                }
                let amount = self.apply(&chain, wanted.min(self.free[at]));
                self.free[at] -= amount;
                self.free[source] += amount;
                return Some(source);
            }
            for goal in 0..self.goals.len() {
                if self.goals[goal].priority < movable || self.link(goal, source).is_none() {
                    continue;
                }
                for from in self.goals[goal].links.iter().rev().map(|l| l.source) {
                    if !seen[from] && self.given[goal][from] > 0 {
                        seen[from] = true;
                        moves[from] = Some((goal, source));
                        queue.push_back(from);
                    }
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal::dec;
    use rust_decimal::prelude::ToPrimitive;

    use super::*;

    fn source(amount: Decimal) -> Source {
        Source {
            amount,
            weighting: WeightingMode::ByTarget,
        }
    }

    fn custom(amount: Decimal) -> Source {
        Source {
            amount,
            weighting: WeightingMode::Custom,
        }
    }

    fn goal(priority: u8, target: Decimal, sources: &[usize]) -> Goal {
        Goal {
            target,
            priority,
            links: sources
                .iter()
                .map(|&source| Link { source, weight: None })
                .collect(),
        }
    }

    /// Sets the goal's weight on one source.
    fn weigh(mut goal: Goal, source: usize, weight: u8) -> Goal {
        let link = goal.links.iter_mut().find(|l| l.source == source).unwrap();
        link.weight = Some(weight);
        goal
    }

    fn totals(parts: &[Vec<Decimal>]) -> Vec<Decimal> {
        parts.iter().map(|p| p.iter().copied().sum()).collect()
    }

    #[test]
    fn a_higher_priority_is_filled_before_a_lower_one() {
        let parts = distribute(
            &[source(dec!(1100))],
            &[
                goal(2, dec!(1000), &[0]),
                goal(1, dec!(1000), &[0]),
                goal(2, dec!(1000), &[0]),
            ],
        );
        assert_eq!(totals(&parts), [dec!(50), dec!(1000), dec!(50)]);
    }

    #[test]
    fn equal_priorities_share_by_target() {
        let parts = distribute(
            &[source(dec!(1100))],
            &[
                goal(1, dec!(1000), &[0]),
                goal(2, dec!(1000), &[0]),
                goal(2, dec!(3000), &[0]),
            ],
        );
        assert_eq!(totals(&parts), [dec!(1000), dec!(25), dec!(75)]);
    }

    #[test]
    fn several_accounts_are_used_in_the_order_of_each_goal() {
        let [tagesgeld, giro, cash] = [0, 1, 2];
        let goals = [
            goal(1, dec!(2500), &[tagesgeld, giro]),
            weigh(goal(2, dec!(1000), &[cash, giro]), giro, 60),
            weigh(goal(2, dec!(3000), &[tagesgeld, giro]), giro, 40),
        ];
        let parts = distribute(
            &[source(dec!(2000)), custom(dec!(1100)), source(dec!(150))],
            &goals,
        );
        assert_eq!(
            parts,
            [
                [dec!(2000), dec!(500)],
                [dec!(150), dec!(360)],
                [dec!(0), dec!(240)]
            ]
        );
        let by_target = distribute(
            &[source(dec!(2000)), source(dec!(1100)), source(dec!(150))],
            &goals,
        );
        assert_eq!(totals(&by_target), [dec!(2500), dec!(300), dec!(450)]);
    }

    #[test]
    fn a_reached_goal_passes_its_share_on() {
        let sources = [custom(dec!(1000))];
        let goals = [
            weigh(goal(1, dec!(100), &[0]), 0, 50),
            weigh(goal(1, dec!(500), &[0]), 0, 25),
            weigh(goal(1, dec!(700), &[0]), 0, 25),
        ];
        assert_eq!(
            totals(&distribute(&sources, &goals)),
            [dec!(100), dec!(450), dec!(450)]
        );
        // Once all of one priority are reached, the next one gets the rest.
        let goals = [
            goal(1, dec!(100), &[0]),
            goal(1, dec!(500), &[0]),
            goal(3, dec!(700), &[0]),
        ];
        assert_eq!(
            totals(&distribute(&sources, &goals)),
            [dec!(100), dec!(500), dec!(400)]
        );
    }

    #[test]
    fn a_goal_moves_to_another_account_when_that_helps_a_goal_with_fewer() {
        let parts = distribute(
            &[source(dec!(1000)), source(dec!(1000))],
            &[goal(1, dec!(1000), &[0, 1]), goal(2, dec!(800), &[0])],
        );
        assert_eq!(parts, [vec![dec!(200), dec!(800)], vec![dec!(800)]]);
    }

    #[test]
    fn a_goal_that_moves_takes_the_next_account_in_its_order() {
        let parts = distribute(
            &[source(dec!(1000)), source(dec!(1000)), source(dec!(1000))],
            &[goal(1, dec!(1000), &[1, 2, 0]), goal(2, dec!(800), &[1])],
        );
        assert_eq!(parts, [vec![dec!(200), dec!(800), dec!(0)], vec![dec!(800)]]);
    }

    #[test]
    fn goals_with_opposite_orders_each_use_their_first_account() {
        let goals = [goal(1, dec!(1000), &[0, 1]), goal(1, dec!(1000), &[1, 0])];
        let parts = distribute(&[source(dec!(1000)), source(dec!(1000))], &goals);
        assert_eq!(parts, [[dec!(1000), dec!(0)], [dec!(1000), dec!(0)]]);
    }

    #[test]
    fn goals_that_stay_short_keep_their_weights_on_every_account() {
        let goals = [
            weigh(goal(1, dec!(5000), &[0, 1]), 0, 80),
            weigh(goal(1, dec!(5000), &[1, 0]), 0, 20),
        ];
        let parts = distribute(&[custom(dec!(1000)), custom(dec!(1000))], &goals);
        assert_eq!(parts, [[dec!(800), dec!(500)], [dec!(500), dec!(200)]]);
    }

    #[test]
    fn a_goal_that_makes_room_keeps_its_first_account_longest() {
        let parts = distribute(
            &[source(dec!(700)), source(dec!(1500)), source(dec!(400))],
            &[goal(1, dec!(600), &[2, 0, 1]), goal(2, dec!(900), &[2, 0])],
        );
        assert_eq!(
            parts,
            [vec![dec!(200), dec!(0), dec!(400)], vec![dec!(200), dec!(700)]]
        );
    }

    /// Each goal prefers the account that the previous one is on, and only one
    /// cent is free: moving cent by cent would never end.
    #[test]
    fn large_amounts_do_not_take_longer() {
        let most = Decimal::from(MAX_AMOUNT) - Decimal::ONE;
        let parts = distribute(
            &[source(most), source(most), source(most + dec!(0.01))],
            &[
                goal(1, most, &[0, 1]),
                goal(1, most, &[1, 2]),
                goal(1, most, &[2, 0]),
            ],
        );
        assert_eq!(parts, [[most, dec!(0)], [most, dec!(0)], [most, dec!(0)]]);
    }

    /// The same, but the way leads into a lot of free money.
    #[test]
    fn moving_into_free_money_does_not_take_longer_for_large_amounts() {
        let most = Decimal::from(MAX_AMOUNT);
        let sources = [source(most), source(most)];
        let goals = [goal(1, most, &[0, 1])];
        let mut plan = Plan::new(&sources, &goals);
        plan.given[0][1] = plan.need[0];
        plan.free[1] = 0;
        plan.need[0] = 0;
        plan.settle();
        assert_eq!(plan.given, [[to_cents(most, MAX_AMOUNT), 0]]);
        assert_eq!(plan.free, [0, to_cents(most, MAX_AMOUNT)]);
    }

    #[test]
    fn a_higher_priority_chooses_its_account_first() {
        let parts = distribute(
            &[source(dec!(7)), source(dec!(7)), source(dec!(1)), source(dec!(4))],
            &[
                goal(3, dec!(1), &[3, 1, 0]),
                goal(3, dec!(6), &[2, 3]),
                goal(1, dec!(7), &[2, 1, 0]),
            ],
        );
        assert_eq!(parts[2], [dec!(0), dec!(6.57), dec!(0.43)]);
    }

    #[test]
    fn the_goal_with_the_lowest_priority_makes_room() {
        for (first, second) in [(1, 2), (2, 1)] {
            let parts = distribute(
                &[source(dec!(1000)), source(dec!(1000)), source(dec!(1000))],
                &[
                    goal(1, dec!(400), &[0, first]),
                    goal(2, dec!(400), &[0, second]),
                    goal(3, dec!(600), &[0]),
                ],
            );
            assert_eq!(
                parts,
                [
                    vec![dec!(400), dec!(0)],
                    vec![dec!(0), dec!(400)],
                    vec![dec!(600)]
                ]
            );
        }
    }

    #[test]
    fn a_goal_without_a_weight_gets_the_average_of_the_others() {
        let parts = distribute(
            &[custom(dec!(300))],
            &[
                weigh(goal(1, dec!(5000), &[0]), 0, 80),
                weigh(goal(1, dec!(5000), &[0]), 0, 20),
                goal(1, dec!(9000), &[0]),
            ],
        );
        assert_eq!(totals(&parts), [dec!(160), dec!(40), dec!(100)]);
    }

    #[test]
    fn a_weight_of_zero_waits_for_the_others() {
        let goals = [
            weigh(goal(1, dec!(500), &[0]), 0, 100),
            weigh(goal(1, dec!(500), &[0]), 0, 0),
        ];
        assert_eq!(
            totals(&distribute(&[custom(dec!(400))], &goals)),
            [dec!(400), dec!(0)]
        );
        assert_eq!(
            totals(&distribute(&[custom(dec!(600))], &goals)),
            [dec!(500), dec!(100)]
        );
    }

    #[test]
    fn overdrawn_accounts_and_goals_without_a_target_or_account_give_nothing() {
        let parts = distribute(
            &[source(dec!(-300)), source(dec!(200))],
            &[
                goal(1, dec!(0), &[1]),
                goal(1, dec!(1000), &[]),
                goal(1, dec!(1000), &[0, 1]),
            ],
        );
        assert_eq!(parts, [vec![dec!(0)], vec![], vec![dec!(0), dec!(200)]]);
    }

    #[test]
    fn cents_are_split_without_a_remainder() {
        let parts = distribute(
            &[source(dec!(100.009))],
            &[
                goal(1, dec!(500), &[0]),
                goal(1, dec!(500), &[0]),
                goal(1, dec!(500), &[0]),
            ],
        );
        assert_eq!(totals(&parts), [dec!(33.34), dec!(33.33), dec!(33.33)]);
    }

    #[test]
    fn the_largest_amounts_do_not_overflow() {
        let goals: Vec<Goal> = (0..60).map(|_| goal(1, Decimal::MAX, &[0, 1])).collect();
        let parts = distribute(&[source(Decimal::MAX), source(Decimal::MAX)], &goals);
        assert!(totals(&parts).iter().all(|t| *t > Decimal::ZERO));
    }

    #[test]
    fn an_account_can_fill_several_goals_of_the_largest_target() {
        let most = Decimal::from(MAX_AMOUNT);
        let goals: Vec<Goal> = (0..50).map(|_| goal(1, most, &[0])).collect();
        let parts = distribute(&[source(most * dec!(50))], &goals);
        assert!(totals(&parts).iter().all(|t| *t == most));
    }

    #[test]
    fn percentages_add_up_to_100() {
        use WeightingMode::{ByTarget, Custom};
        let third = (dec!(700), None);
        assert_eq!(percentages(ByTarget, &[third, third, third]), [34, 33, 33]);
        assert_eq!(
            percentages(ByTarget, &[(dec!(1000), Some(9)), (dec!(3000), None)]),
            [25, 75]
        );
        assert_eq!(
            percentages(Custom, &[(dec!(1), Some(60)), (dec!(1), Some(40))]),
            [60, 40]
        );
        assert_eq!(
            percentages(
                Custom,
                &[(dec!(1), Some(80)), (dec!(1), Some(20)), (dec!(1), None)]
            ),
            [54, 13, 33]
        );
        // Without any weight above zero the targets decide, and without any
        // target all get the same.
        assert_eq!(
            percentages(Custom, &[(dec!(1), Some(0)), (dec!(3), None)]),
            [25, 75]
        );
        assert_eq!(percentages(ByTarget, &[(dec!(0), None); 2]), [50, 50]);
        assert_eq!(percentages(ByTarget, &[]), Vec::<u8>::new());
    }

    #[test]
    fn raising_one_share_lowers_the_others_in_proportion() {
        assert_eq!(rebalance(&[60, 40], 0, 70), [70, 30]);
        assert_eq!(rebalance(&[20, 60, 20], 0, 60), [60, 30, 10]);
        assert_eq!(rebalance(&[50, 25, 25], 0, 49), [49, 26, 25]);
        assert_eq!(rebalance(&[20, 60, 20], 1, 100), [0, 100, 0]);
        assert_eq!(rebalance(&[100, 0, 0], 0, 40), [40, 30, 30]);
        assert_eq!(rebalance(&[100], 0, 40), [100]);
    }

    /// Pseudo-random numbers (xorshift), the same on every run.
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    /// The most that goals can get from the sources, by augmenting paths.
    fn max_flow(sources: &[Source], goals: &[&Goal]) -> i64 {
        let cents = |d: Decimal| i64::try_from((d * dec!(100)).round().to_i128().unwrap()).unwrap();
        let (s, n) = (sources.len(), sources.len() + goals.len() + 2);
        let mut cap = vec![vec![0i64; n]; n];
        for (i, src) in sources.iter().enumerate() {
            cap[n - 2][i] = cents(src.amount.max(Decimal::ZERO));
        }
        for (j, g) in goals.iter().enumerate() {
            cap[s + j][n - 1] = cents(g.target);
            for l in &g.links {
                cap[l.source][s + j] = i64::MAX / 4;
            }
        }
        let mut flow = 0;
        loop {
            let mut from = vec![usize::MAX; n];
            let mut queue = std::collections::VecDeque::from([n - 2]);
            while let Some(u) = queue.pop_front() {
                for v in 0..n {
                    if v != n - 2 && from[v] == usize::MAX && cap[u][v] > 0 {
                        from[v] = u;
                        queue.push_back(v);
                    }
                }
            }
            if from[n - 1] == usize::MAX {
                return flow;
            }
            let path: Vec<(usize, usize)> = std::iter::successors(Some((from[n - 1], n - 1)), |&(u, _)| {
                (u != n - 2).then(|| (from[u], u))
            })
            .collect();
            let step = path.iter().map(|&(u, v)| cap[u][v]).min().unwrap();
            for (u, v) in path {
                cap[u][v] -= step;
                cap[v][u] += step;
            }
            flow += step;
        }
    }

    #[test]
    fn no_goal_stays_short_while_the_accounts_could_fill_it() {
        let mut rnd = Random(0x9e37_79b9_7f4a_7c15);
        for case in 0..3000 {
            let sources: Vec<Source> = (0..1 + rnd.below(4))
                .map(|_| Source {
                    amount: Decimal::new(rnd.below(200_000) as i64 - 20_000, 2),
                    weighting: if rnd.below(2) == 0 {
                        WeightingMode::ByTarget
                    } else {
                        WeightingMode::Custom
                    },
                })
                .collect();
            let goals: Vec<Goal> = (0..1 + rnd.below(6))
                .map(|_| {
                    let mut order: Vec<usize> = (0..sources.len()).collect();
                    for i in (1..order.len()).rev() {
                        order.swap(i, rnd.below(i as u64 + 1) as usize);
                    }
                    order.truncate(rnd.below(sources.len() as u64 + 1) as usize);
                    Goal {
                        target: Decimal::new(rnd.below(150_000) as i64, 2),
                        priority: 1 + rnd.below(3) as u8,
                        links: order
                            .into_iter()
                            .map(|source| Link {
                                source,
                                weight: (rnd.below(3) > 0).then(|| rnd.below(101) as u8),
                            })
                            .collect(),
                    }
                })
                .collect();
            let parts = distribute(&sources, &goals);
            assert!(parts.iter().flatten().all(|p| *p >= Decimal::ZERO), "case {case}");
            for (goal, total) in goals.iter().zip(totals(&parts)) {
                assert!(total <= goal.target, "case {case}: more than the target");
            }
            for (i, source) in sources.iter().enumerate() {
                let used: Decimal = goals
                    .iter()
                    .zip(&parts)
                    .flat_map(|(g, p)| g.links.iter().zip(p))
                    .filter(|(l, _)| l.source == i)
                    .map(|(_, p)| *p)
                    .sum();
                assert!(
                    used <= source.amount.max(Decimal::ZERO),
                    "case {case}: more than the account holds"
                );
            }
            let mut free: Vec<Decimal> = sources.iter().map(|s| s.amount.max(Decimal::ZERO)).collect();
            for (goal, part) in goals.iter().zip(&parts) {
                for (link, amount) in goal.links.iter().zip(part) {
                    free[link.source] -= amount;
                }
            }
            // Pairs of a source a full goal's money is on and one it prefers.
            let mut wishes = Vec::new();
            for (goal, part) in goals.iter().zip(&parts) {
                for (at, _) in part.iter().enumerate().filter(|(_, p)| !p.is_zero()) {
                    for better in &goal.links[..at] {
                        assert!(
                            free[better.source].is_zero(),
                            "case {case}: a preferred account has money left"
                        );
                        if part.iter().sum::<Decimal>() == goal.target {
                            wishes.push((goal.links[at].source, better.source));
                        }
                    }
                }
            }
            assert!(
                wishes.iter().all(|&(from, to)| !wishes.contains(&(to, from))),
                "case {case}: two goals could swap accounts"
            );
            for priority in 1..=3 {
                let (served, got): (Vec<&Goal>, Vec<Decimal>) = goals
                    .iter()
                    .zip(totals(&parts))
                    .filter(|(g, _)| g.priority <= priority)
                    .unzip();
                assert_eq!(
                    got.iter().sum::<Decimal>(),
                    Decimal::new(max_flow(&sources, &served), 2),
                    "case {case}: priority {priority} could get more"
                );
            }
        }
    }
}
