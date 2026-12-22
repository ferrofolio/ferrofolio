//! Works out how much each savings goal has. The server fills the summary
//! with it; clients can use it to preview a change before saving it.

use ferrofolio_core::savings_goal::{Goal, Link, Source, distribute};
pub use ferrofolio_core::savings_goal::{LOWEST_PRIORITY, percentages, rebalance};
use rust_decimal::Decimal;

use crate::Money;
use crate::portfolio::{Account, SavingsGoal, SavingsGoalShare, SavingsGoalSummary};

/// What each goal has and lacks, in the order given. Archived accounts,
/// accounts in another currency than the goal and credit cards hold nothing
/// for a goal.
pub fn progress(accounts: &[Account], goals: &[SavingsGoal]) -> Vec<SavingsGoalSummary> {
    let sources: Vec<Source> = accounts
        .iter()
        .map(|a| Source {
            amount: a.value.map_or(Decimal::ZERO, |v| v.amount),
            weighting: a.goal_weighting.mode,
        })
        .collect();
    let links = |goal: &SavingsGoal| -> Vec<Link> {
        goal.account_ids
            .iter()
            .filter_map(|id| {
                let source = accounts.iter().position(|a| a.id == *id)?;
                let account = &accounts[source];
                let usable =
                    !account.archived && account.kind.can_save() && account.currency == goal.target.currency;
                usable.then(|| Link {
                    source,
                    weight: account.goal_weighting.weight(goal.id),
                })
            })
            .collect()
    };
    let inputs: Vec<Goal> = goals
        .iter()
        .map(|g| Goal {
            target: g.target.amount,
            priority: g.priority,
            links: links(g),
        })
        .collect();
    goals
        .iter()
        .zip(&inputs)
        .zip(distribute(&sources, &inputs))
        .map(|((goal, input), parts)| {
            let money = |amount| Money::new(amount, goal.target.currency);
            let saved: Decimal = parts.iter().sum();
            SavingsGoalSummary {
                goal: goal.clone(),
                saved: money(saved.normalize()),
                missing: money((goal.target.amount - saved).max(Decimal::ZERO).normalize()),
                accounts: input
                    .links
                    .iter()
                    .zip(parts)
                    .filter(|(_, part)| !part.is_zero())
                    .map(|(link, part)| SavingsGoalShare {
                        account_id: accounts[link.source].id,
                        amount: money(part),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// What is left on an account once the goals have their share. An overdrawn
/// account has nothing left.
pub fn free(account: &Account, goals: &[SavingsGoalSummary]) -> Decimal {
    let used: Decimal = goals
        .iter()
        .flat_map(|g| &g.accounts)
        .filter(|share| share.account_id == account.id)
        .map(|share| share.amount.amount)
        .sum();
    account
        .value
        .map_or(Decimal::ZERO, |v| v.amount.max(Decimal::ZERO) - used)
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::portfolio::{GoalWeight, GoalWeighting};
    use crate::{AccountKind, Currency, WeightingMode};

    fn eur(amount: i64) -> Money {
        Money::new(Decimal::from(amount), Currency::EUR)
    }

    fn account(id: u128, kind: AccountKind, value: Option<Money>) -> Account {
        Account {
            id: Uuid::from_u128(id),
            name: format!("Account {id}"),
            kind,
            currency: value.map_or(Currency::EUR, |v| v.currency),
            institution: None,
            iban: None,
            archived: false,
            balance: None,
            value,
            goal_weighting: GoalWeighting::default(),
            interest: None,
        }
    }

    fn goal(id: u128, priority: u8, target: i64, accounts: &[u128]) -> SavingsGoal {
        SavingsGoal {
            id: Uuid::from_u128(id),
            name: format!("Goal {id}"),
            priority,
            target: eur(target),
            account_ids: accounts.iter().map(|&a| Uuid::from_u128(a)).collect(),
            color: 1,
        }
    }

    #[test]
    fn goals_show_what_they_have_what_is_missing_and_where_it_is() {
        let [giro, savings, cash] = [1, 2, 3];
        let mut checking = account(giro, AccountKind::Checking, Some(eur(1100)));
        checking.goal_weighting = GoalWeighting {
            mode: WeightingMode::Custom,
            weights: vec![
                GoalWeight {
                    goal_id: Uuid::from_u128(12),
                    weight: 60,
                },
                GoalWeight {
                    goal_id: Uuid::from_u128(13),
                    weight: 40,
                },
            ],
        };
        let accounts = [
            checking,
            account(savings, AccountKind::Savings, Some(eur(2000))),
            account(cash, AccountKind::Cash, Some(eur(150))),
        ];
        let goals = [
            goal(11, 1, 2500, &[savings, giro]),
            goal(12, 2, 1000, &[cash, giro]),
            goal(13, 2, 3000, &[savings, giro]),
        ];
        let share = |account: u128, amount: i64| SavingsGoalShare {
            account_id: Uuid::from_u128(account),
            amount: eur(amount),
        };
        let summary = |goal: &SavingsGoal, saved, missing, accounts| SavingsGoalSummary {
            goal: goal.clone(),
            saved: eur(saved),
            missing: eur(missing),
            accounts,
        };
        assert_eq!(
            progress(&accounts, &goals),
            [
                summary(&goals[0], 2500, 0, vec![share(savings, 2000), share(giro, 500)]),
                summary(&goals[1], 510, 490, vec![share(cash, 150), share(giro, 360)]),
                summary(&goals[2], 240, 2760, vec![share(giro, 240)]),
            ]
        );
    }

    #[test]
    fn free_is_what_the_goals_leave() {
        let savings = account(1, AccountKind::Savings, Some(eur(1000)));
        let overdrawn = account(2, AccountKind::Checking, Some(eur(-50)));
        let goals = progress(
            &[savings.clone(), overdrawn.clone()],
            &[goal(8, 1, 300, &[1]), goal(9, 2, 200, &[2, 1])],
        );
        assert_eq!(free(&savings, &goals), Decimal::from(500));
        assert_eq!(free(&overdrawn, &goals), Decimal::ZERO);
        assert_eq!(free(&account(3, AccountKind::Cash, None), &goals), Decimal::ZERO);
    }

    #[test]
    fn accounts_that_cannot_hold_the_money_count_as_empty() {
        let mut archived = account(1, AccountKind::Savings, Some(eur(500)));
        archived.archived = true;
        let usd = Money::new(Decimal::from(500), Currency::USD);
        let accounts = [
            archived,
            account(2, AccountKind::Savings, Some(usd)),
            account(3, AccountKind::CreditCard, Some(eur(500))),
            account(4, AccountKind::Savings, None),
            account(5, AccountKind::Brokerage, Some(eur(70))),
        ];
        // Account 6 is not in the list.
        let [result] = progress(&accounts, &[goal(9, 1, 1000, &[1, 2, 3, 4, 5, 6])])
            .try_into()
            .unwrap();
        assert_eq!((result.saved, result.missing), (eur(70), eur(930)));
        assert_eq!(result.accounts.len(), 1);
    }
}
