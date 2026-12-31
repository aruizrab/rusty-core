//! Many things in many orders.

use rusty_core_types::mix;

use super::*;

/// A session, and what the UPF lets it use.
#[derive(Clone, Copy)]
struct Traffic {
    charging: ChargingRef,
    granted: Granted,
}

impl Traffic {
    fn use_some(self, random: u64) -> u64 {
        match self.granted {
            Granted::Portion { octets, .. } | Granted::Last { octets } => random % (octets + 1),
            Granted::Suspended { report_every } => random % (2 * report_every),
        }
    }
}

struct Run {
    seed: u64,
    count: u64,
    network: Network,
    open: Vec<Traffic>,
    opened: u8,
    /// How much the phone got in the whole run.
    data: u64,
    money: u64,
    total: Charge,
}

impl Run {
    fn random(&mut self, most: u64) -> u64 {
        self.count += 1;
        mix(mix(self.seed) ^ self.count) % most
    }

    fn one_of_them(&mut self) -> Option<usize> {
        let most = u64::try_from(self.open.len()).unwrap();
        (most > 0).then(|| usize::try_from(self.random(most)).unwrap())
    }

    fn step(&mut self) {
        let log = match self.random(9) {
            0 if self.open.len() < 4 => {
                self.opened += 1;
                let request = self.network.asks(1 + self.opened % 15);
                let (created, log) = self.network.create(request);
                let created = created.unwrap();
                self.open.push(Traffic {
                    charging: created.reference,
                    granted: created.granted,
                });
                log
            }
            1 => {
                let amount = self.random(300);
                self.data += amount;
                self.network.command(Command::AddData {
                    supi: supi(),
                    amount,
                })
            }
            2 => {
                let amount = self.random(5);
                self.money += amount;
                self.network.command(Command::AddMoney {
                    supi: supi(),
                    amount: Money(amount),
                })
            }
            3 => return self.end_one(),
            // Long enough that one that uses nothing is idle.
            4 => self.network.wait(Duration::from_secs(6)),
            5 => {
                let amount = Some(self.random(300));
                self.network.command(Command::UseUpData {
                    supi: supi(),
                    amount,
                })
            }
            _ => {
                let Some(which) = self.one_of_them() else {
                    return;
                };
                let random = self.random(u64::MAX);
                let traffic = self.open[which];
                let octets = traffic.use_some(random);
                let (granted, log) = self.network.uses(traffic.charging, octets);
                self.open[which].granted = granted;
                log
            }
        };
        self.follow(log);
    }

    fn end_one(&mut self) {
        let Some(which) = self.one_of_them() else {
            return;
        };
        let random = self.random(u64::MAX);
        let traffic = self.open.remove(which);
        let octets = traffic.use_some(random);
        let (_, log) = self.network.release(traffic.charging, octets);
        for event in &log.reported {
            if let Event::SessionCharged { used, charge, .. } = event {
                let parts = charge.included + charge.paid + charge.unpaid;
                assert_eq!(parts, used.total(), "seed {}", self.seed);
                self.total = self.total.plus(*charge);
            }
        }
        self.follow(log);
    }

    /// Without traffic, no session keeps all for itself while another one has to stop.
    fn nobody_waits_for_idle_ones(&mut self) {
        for _ in 0..6 {
            let mut logs = vec![self.network.wait(Duration::from_secs(10))];
            while let Some(log) = logs.pop() {
                for charging in log.notified() {
                    self.network.answer(&log, charging);
                    let (granted, log) = self.network.uses(charging, 0);
                    let known = self.open.iter_mut().find(|it| it.charging == charging);
                    known.unwrap().granted = granted;
                    logs.push(log);
                }
            }
        }
        let has = |it: &Traffic| match it.granted {
            Granted::Portion { octets, .. } | Granted::Last { octets } => octets,
            Granted::Suspended { .. } => 1,
        };
        let most = self.open.iter().map(has).max().unwrap_or(0);
        let least = self.open.iter().map(has).min().unwrap_or(0);
        assert!(most <= 1 || least > 0, "seed {}: one has {most}", self.seed);
        // Then nothing goes on.
        self.network.wait(Duration::from_secs(20));
        let log = self.network.wait(Duration::from_mins(5));
        assert_eq!((log.sent.len(), log.looks), (0, 0), "seed {}", self.seed);
    }

    /// Those that shall ask again do so, which wakes others, but not for ever.
    fn follow(&mut self, log: Log) {
        let mut logs = vec![log];
        for count in 0.. {
            assert!(count < 200, "seed {}: it never ends", self.seed);
            let Some(log) = logs.pop() else {
                return;
            };
            for charging in log.notified() {
                self.network.answer(&log, charging);
                let random = self.random(u64::MAX);
                let known = self.open.iter_mut().find(|it| it.charging == charging);
                let known = known.unwrap();
                let octets = known.use_some(random);
                let (granted, log) = self.network.uses(charging, octets);
                known.granted = granted;
                logs.push(log);
            }
        }
    }
}

/// Without a restart, nobody can use more than there is, and the sums are right.
#[test]
fn it_never_grants_more_than_there_is() {
    for seed in 0..1000 {
        let when_empty = if seed % 3 == 0 {
            WhenEmpty::LetPass
        } else {
            WhenEmpty::Stop
        };
        let [data, money, portion] = [3000, 50, 900].map(|most| mix(mix(seed) ^ most) % most);
        let terms = Terms {
            included: data,
            when_empty,
            balance: Some(Money(money)),
            ..TERMS
        };
        let mut run = Run {
            seed,
            count: 1_000_000,
            network: Network::new(terms, portion),
            open: Vec::new(),
            opened: 0,
            data,
            money,
            total: Charge::default(),
        };
        for _ in 0..80 {
            run.step();
        }
        run.nobody_waits_for_idle_ones();
        while !run.open.is_empty() {
            run.end_one();
        }
        let all = run.total;
        assert!(all.included <= run.data, "seed {seed}");
        assert!(all.cost.0 <= run.money, "seed {seed}");
        // What is paid for is at least what was used, and at most one unit is left.
        let bought = all.cost.0 / 2 * 100;
        assert!((all.paid..all.paid + 100).contains(&bought), "seed {seed}");
        assert!(
            when_empty == WhenEmpty::LetPass || all.unpaid == 0,
            "seed {seed}"
        );
    }
}
