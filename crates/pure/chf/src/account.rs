//! What a phone has: data that its contract includes, data that it has paid for, and money.

use core::time::Duration;

use rusty_core_node::{Periods, Time};
use rusty_core_types::Money;
use serde::{Deserialize, Serialize};

/// What a contract says about data and money.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    /// How many octets cost nothing in each period, in both directions together.
    pub included: u64,
    /// How many of them are gone at the start.
    pub used_before: u64,
    /// After this time, a new period begins. If absent, none does.
    pub renews_every: Option<Duration>,
    /// When that happens first, since the start. If absent, after one period.
    pub first_renewal: Option<Duration>,
    /// What `per` octets cost after that. With 0, they cost nothing.
    pub price: Money,
    /// How many octets one price buys, at least one. One that has begun costs the whole price.
    pub per: u64,
    /// How much money there is at the start. If absent, the phone pays later, without a limit.
    pub balance: Option<Money>,
    /// What happens when there is not enough money for the next octet.
    pub when_empty: WhenEmpty,
}

/// What happens when the money of a phone is used up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhenEmpty {
    /// Nothing passes any more. The phone keeps its sessions.
    Stop,
    /// Everything passes and costs nothing.
    LetPass,
}

/// What some octets were charged as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    /// How many were included in the contract.
    pub included: u64,
    /// How many were paid for.
    pub paid: u64,
    /// How many passed although there was no money for them, and cost nothing.
    pub unpaid: u64,
    /// What they cost.
    pub cost: Money,
}

impl Charge {
    /// Both together.
    #[must_use]
    pub const fn plus(self, other: Self) -> Self {
        Self {
            included: self.included.saturating_add(other.included),
            paid: self.paid.saturating_add(other.paid),
            unpaid: self.unpaid.saturating_add(other.unpaid),
            cost: self.cost.plus(other.cost),
        }
    }
}

/// When octets were used that the CHF hears of only now. If both are true, the later one here counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Before {
    /// Before a new period began. The included data of that is not for them.
    Period,
    /// Before included data was taken away. It was still there then.
    Taken,
    /// While the phone had nothing, before it got data or money.
    Supply,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Account {
    terms: Terms,
    /// How many included octets are left.
    left: u64,
    /// The same before a new period began or some was taken away, for what was used then and is not
    /// reported yet.
    left_before: u64,
    /// How many octets are paid for and not used. They stay when a period ends.
    rest: u64,
    balance: Option<Money>,
    pub(crate) periods: Periods,
}

impl Account {
    /// The contract counts from now on.
    pub(crate) fn new(terms: Terms, now: Time) -> Self {
        Self {
            left: terms.included.saturating_sub(terms.used_before),
            left_before: 0,
            rest: 0,
            balance: terms.balance,
            periods: Periods::new(terms.renews_every, terms.first_renewal, now),
            terms: Terms {
                per: terms.per.max(1),
                ..terms
            },
        }
    }

    pub(crate) const fn when_empty(&self) -> WhenEmpty {
        self.terms.when_empty
    }

    pub(crate) const fn included_left(&self) -> u64 {
        self.left
    }

    pub(crate) const fn balance(&self) -> Option<Money> {
        self.balance
    }

    /// How many times the phone can pay the price.
    const fn affordable_units(&self) -> u64 {
        match self.balance {
            Some(Money(balance)) if self.terms.price.0 > 0 => balance / self.terms.price.0,
            _ => u64::MAX,
        }
    }

    /// How many octets the phone can still use, with all its money.
    pub(crate) const fn affordable(&self) -> u64 {
        let to_buy = self.affordable_units().saturating_mul(self.terms.per);
        to_buy.saturating_add(self.rest).saturating_add(self.left)
    }

    /// Charges for what was used: first the included octets, then those that are paid for already. For
    /// the others it pays, as long as there is money.
    pub(crate) fn charge(&mut self, octets: u64, before: Option<Before>) -> Charge {
        if before == Some(Before::Supply) {
            return Charge {
                unpaid: octets,
                ..Charge::default()
            };
        }
        let included = match before {
            Some(_) => &mut self.left_before,
            None => &mut self.left,
        };
        let free = octets.min(*included);
        *included -= free;
        if before == Some(Before::Taken) {
            // It was used before the rest was taken, so it is not there any more either.
            self.left = self.left.saturating_sub(free);
        }
        let to_pay = octets - free;
        let missing = to_pay.saturating_sub(self.rest);
        let per = self.terms.per;
        let units = missing.div_ceil(per).min(self.affordable_units());
        let cost = self.terms.price.times(units);
        self.balance = self.balance.map(|balance| balance.minus(cost));
        let there = self.rest.saturating_add(units.saturating_mul(per));
        let paid = to_pay.min(there);
        self.rest = there - paid;
        Charge {
            included: free,
            paid,
            unpaid: to_pay - paid,
            cost,
        }
    }

    pub(crate) const fn add_data(&mut self, amount: u64) {
        self.left = self.left.saturating_add(amount);
    }

    /// Takes included data away. Returns how much.
    pub(crate) fn take_data(&mut self, amount: Option<u64>) -> u64 {
        let amount = amount.map_or(self.left, |amount| amount.min(self.left));
        self.left_before = self.left;
        self.left -= amount;
        amount
    }

    /// Without a balance, there is nothing that could grow.
    pub(crate) fn add_money(&mut self, amount: Money) {
        self.balance = self.balance.map(|balance| balance.plus(amount));
    }

    /// Begins a new period. What was left of the included data is gone. Returns the new amount.
    pub(crate) const fn renew(&mut self) -> u64 {
        self.left_before = self.left;
        self.left = self.terms.included;
        self.left
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMS: Terms = Terms {
        included: 100,
        used_before: 40,
        renews_every: None,
        first_renewal: None,
        price: Money(3),
        per: 10,
        balance: Some(Money(10)),
        when_empty: WhenEmpty::Stop,
    };

    fn account(terms: Terms) -> Account {
        Account::new(terms, Time::ZERO)
    }

    const fn charge(included: u64, paid: u64, unpaid: u64, cost: u64) -> Charge {
        Charge {
            included,
            paid,
            unpaid,
            cost: Money(cost),
        }
    }

    #[test]
    fn included_data_goes_first_and_each_price_that_has_begun_counts() {
        let mut account = account(TERMS);
        // Three times 10 octets for 9 of the 10.
        assert_eq!(account.affordable(), 60 + 30);
        assert_eq!(account.charge(59, None), charge(59, 0, 0, 0));
        assert_eq!(account.charge(3, None), charge(1, 2, 0, 3));
        assert_eq!(account.affordable(), 8 + 20);
        // The rest of what is paid for.
        assert_eq!(account.charge(8, None), charge(0, 8, 0, 0));
        assert_eq!(account.balance(), Some(Money(7)));
        assert_eq!(account.charge(11, None), charge(0, 11, 0, 6));
        // It has money, but not enough for the price.
        assert_eq!(account.charge(12, None), charge(0, 9, 3, 0));
        assert_eq!(account.balance(), Some(Money(1)));
        assert_eq!(account.affordable(), 0);
        account.add_money(Money(2));
        assert_eq!(account.affordable(), 10);
    }

    #[test]
    fn without_a_balance_it_pays_later() {
        let mut account = account(Terms {
            balance: None,
            ..TERMS
        });
        account.add_money(Money(5));
        assert_eq!(account.balance(), None);
        assert_eq!(account.charge(60 + 95, None), charge(60, 95, 0, 30));
        assert_eq!(account.affordable(), u64::MAX);
    }

    #[test]
    fn a_price_buys_at_least_one_octet() {
        let account = account(Terms { per: 0, ..TERMS });
        assert_eq!(account.affordable(), 60 + 3);
    }

    #[test]
    fn a_price_of_nothing_needs_no_money() {
        let mut account = account(Terms {
            price: Money(0),
            balance: Some(Money(0)),
            ..TERMS
        });
        assert_eq!(account.charge(1000, None), charge(60, 940, 0, 0));
        assert_eq!(account.affordable(), u64::MAX);
    }

    #[test]
    fn a_new_period_brings_data_and_keeps_what_is_paid_for() {
        let mut account = account(TERMS);
        account.charge(58, None);
        assert_eq!(account.renew(), 100);
        // Used before, so the new data is not for it.
        let late = Some(Before::Period);
        assert_eq!(account.charge(5, late), charge(2, 3, 0, 3));
        assert_eq!(account.included_left(), 100);
        assert_eq!(account.charge(107, None), charge(100, 7, 0, 0));
        assert_eq!(account.balance(), Some(Money(7)));
    }

    #[test]
    fn what_was_used_without_money_stays_free() {
        let mut account = account(TERMS);
        account.charge(90, None);
        account.add_data(50);
        let late = Some(Before::Supply);
        assert_eq!(account.charge(5, late), charge(0, 0, 5, 0));
        assert_eq!(account.included_left(), 50);
    }

    #[test]
    fn what_was_used_before_data_was_taken_was_still_there() {
        let mut account = account(TERMS);
        let late = Some(Before::Taken);
        assert_eq!(account.take_data(Some(5)), 5);
        // Of the 60 there were, 7 were used and 5 taken.
        assert_eq!(account.charge(7, late), charge(7, 0, 0, 0));
        assert_eq!(account.included_left(), 48);
        assert_eq!(account.take_data(None), 48);
        assert_eq!(account.charge(8, late), charge(8, 0, 0, 0));
        assert_eq!(account.included_left(), 0);
        assert_eq!(account.take_data(Some(5)), 0);
    }

    #[test]
    fn the_largest_numbers_are_no_problem() {
        let mut account = account(Terms {
            price: Money(u64::MAX),
            per: 1,
            balance: Some(Money(u64::MAX)),
            ..TERMS
        });
        assert_eq!(account.affordable(), 61);
        let all = charge(60, 1, u64::MAX - 61, u64::MAX);
        assert_eq!(account.charge(u64::MAX, None), all);
        account.add_money(Money(u64::MAX));
        account.add_money(Money(u64::MAX));
        assert_eq!(account.balance(), Some(Money(u64::MAX)));
    }
}
