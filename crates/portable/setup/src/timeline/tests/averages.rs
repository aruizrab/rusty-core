//! Tests of phones that come and go by themselves.

use super::*;
use rusty_core_scenario::Part;

/// A group of this size with these steps, for so many hours.
fn homes(count: u32, steps: &str, hours: u32) -> String {
    format!(
        "format: 2
seed: 1
network: {{plmn: 999-70, slices: [\"1\"]}}
gnbs: {{gnb-1: {{id: 000001/24, tracking_area: \"000001\"}}}}
phones: {{}}
groups:
  homes: {{count: {count}, first_supi: imsi-999700000100001, gnbs: [gnb-1]}}
timeline:
{steps}
capture: {{interfaces: [n2]}}
stop: {{at: {hours}h}}
"
    )
}

const HOUR: Duration = Duration::from_secs(3600);

/// Who comes and goes when.
struct Presence {
    /// How many come, or go if it is less than zero.
    changes: Vec<(Duration, i32)>,
    size: f64,
}

impl Presence {
    fn new(run: &Run, size: u32) -> Self {
        let changes = run.of_group("homes");
        let changes = changes.iter().map(|told| {
            let change = match told.message {
                Message::Command(Command::Register) => 1,
                Message::Command(Command::Deregister | Command::Vanish { .. }) => -1,
                ref other => panic!("{other:?}"),
            };
            (told.at, change)
        });
        Self {
            changes: changes.collect(),
            size: size.into(),
        }
    }

    /// The share of those who are there at this moment.
    fn at(&self, time: Duration) -> f64 {
        let changes = self.changes.iter().take_while(|(at, _)| *at <= time);
        let there: i32 = changes.map(|(_, change)| change).sum();
        f64::from(there) / self.size
    }

    /// Expects this share at a moment, give or take four standard deviations. That is wrong
    /// once in 16,000 times by chance.
    fn assert(&self, time: Duration, share: f64) {
        let deviation = (share * (1.0 - share) / self.size).sqrt();
        let found = self.at(time);
        let off = (found - share).abs();
        assert!(
            off <= 4.0 * deviation,
            "{found} instead of {share} at {time:?}"
        );
    }
}

/// How long each stay and each absence is that begins and ends during the run.
fn lengths(run: &Run) -> [Vec<Duration>; 2] {
    let mut before = BTreeMap::new();
    let mut found = [Vec::new(), Vec::new()];
    for told in run.of_group("homes") {
        let comes = told.message == Message::Command(Command::Register);
        if let Some((at, was_there)) = before.insert(&told.phone, (told.at, comes)) {
            assert_ne!(comes, was_there, "{told:?}");
            found[usize::from(comes)].push(told.at.saturating_sub(at));
        }
    }
    found
}

fn just_before(time: Duration) -> Duration {
    time.saturating_sub(Duration::from_nanos(1))
}

fn mean(all: &[Duration]) -> Duration {
    all.iter().sum::<Duration>() / u32::try_from(all.len()).unwrap()
}

/// Expects about this time, give or take 5%.
fn assert_near(found: Duration, expected: Duration) {
    assert!(
        found.abs_diff(expected) * 20 <= expected,
        "{found:?} instead of {expected:?}"
    );
}

#[test]
fn the_average_holds_for_a_whole_day() {
    let night = "  night: {at: 1h, who: homes, do: keep_online, average: \"30%\", stay: 20min, abrupt: \"5%\"}";
    let run = Run::new(&homes(2000, night, 25));
    let there = Presence::new(&run, 2000);
    assert!(there.at(just_before(HOUR)).abs() < 1e-9);
    let times: Vec<_> = (0..24 * 4)
        .map(|quarter| HOUR + HOUR / 4 * quarter)
        .collect();
    for &time in &times {
        there.assert(time, 0.3);
    }
    let all: f64 = times.iter().map(|time| there.at(*time)).sum();
    let mean_share = all / 96.0;
    assert!((mean_share - 0.3).abs() < 0.005, "{mean_share}");

    let [stays, absences] = lengths(&run);
    assert_near(mean(&stays), Duration::from_mins(20));
    // 20 minutes × 70% ÷ 30%.
    assert_near(mean(&absences), Duration::from_mins(20) * 7 / 3);
    let leaving = run.of_group("homes");
    let count = |command| {
        let command = Message::Command(command);
        let told = leaving.iter().filter(|told| told.message == command);
        told.count()
    };
    let [vanish, leave] = [Command::Vanish { keeps_keys: false }, Command::Deregister].map(count);
    let share = (vanish * 1000) / (vanish + leave);
    assert!((45..=55).contains(&share), "{share} of 1000 vanish");
}

/// Without new times at a change, it would drop again as those leave early who came at once.
#[test]
fn a_change_holds_at_once_and_from_then_on() {
    for (first, second) in [(30, 85), (85, 30), (0, 100), (100, 0), (50, 50)] {
        let steps = format!(
            "  first: {{at: 1h, who: homes, do: keep_online, average: \"{first}%\", stay: 1h}}\n  \
             second: {{at: 5h, who: homes, do: keep_online, average: \"{second}%\", stay: 1h}}"
        );
        let there = Presence::new(&Run::new(&homes(2000, &steps, 12)), 2000);
        there.assert(just_before(5 * HOUR), f64::from(first) / 100.0);
        for quarter in 0..28 {
            let time = 5 * HOUR + HOUR / 4 * quarter;
            there.assert(time, f64::from(second) / 100.0);
        }
    }
}

#[test]
fn a_ramp_is_a_straight_line() {
    for (first, second) in [(30, 85), (85, 30), (0, 100), (100, 0)] {
        let steps = format!(
            "  first: {{at: 0s, who: homes, do: keep_online, average: \"{first}%\", stay: 30min}}\n  \
             second: {{at: 2h, who: homes, do: keep_online, average: \"{second}%\", stay: 1h, ramp: 4h}}"
        );
        let there = Presence::new(&Run::new(&homes(4000, &steps, 12)), 4000);
        for quarter in 0..40 {
            let past = f64::from(quarter.min(16)) / 16.0;
            let share = f64::from(first) + past * (f64::from(second) - f64::from(first));
            there.assert(2 * HOUR + HOUR / 4 * quarter, share / 100.0);
        }
    }
}

/// A new average can come while the one before is still on its way.
#[test]
fn a_ramp_starts_from_where_the_last_one_got() {
    let steps = "  up: {at: 0s, who: homes, do: keep_online, average: \"80%\", stay: 1h, ramp: 4h}
  down: {at: 2h, who: homes, do: keep_online, average: \"0%\", stay: 1h, ramp: 2h}";
    let there = Presence::new(&Run::new(&homes(4000, steps, 5)), 4000);
    for (quarters, share) in [(4, 0.2), (8, 0.4), (12, 0.2), (16, 0.0), (19, 0.0)] {
        there.assert(HOUR / 4 * quarters, share);
    }
}

#[test]
fn each_round_draws_an_average_and_nothing_piles_up() {
    let steps = "  night: {at: 0s, who: homes, do: keep_online, average: \"30%\", stay: 30min, every: 24h}
  day: {at: 8h, who: homes, do: keep_online, average: {from: 600, to: 900}, stay: 1h, ramp: 2h, every: 24h}";
    let run = Run::new(&homes(1000, steps, 24 * 7));
    let there = Presence::new(&run, 1000);
    let mut averages = BTreeSet::new();
    for (at, said) in &run.said {
        let (StepEvent::Began { average, .. } | StepEvent::NextRound { average, .. }) = said else {
            panic!("{said:?}");
        };
        match average {
            Some(Part::Share(share)) => assert_eq!(*share, 30),
            Some(Part::Count(count)) => {
                assert!((600..=900).contains(count), "{count}");
                averages.insert(*count);
                let share = f64::from(*count) / 1000.0;
                there.assert(*at + 2 * HOUR, share);
                there.assert(*at + 15 * HOUR, share);
            }
            None => panic!("{said:?}"),
        }
    }
    assert_eq!(averages.len(), 7);
    // One for each phone, one for each step, and those who follow it now.
    assert!(run.most_waiting <= 1003, "{}", run.most_waiting);
}

/// Neither others in the group nor other steps change when a phone comes and goes.
#[test]
fn phones_do_not_depend_on_each_other() {
    let step = "  life: {at: 1s, who: homes, do: keep_online, average: \"40%\", stay: 10min}";
    let few = Run::new(&homes(20, step, 10));
    let steps = format!("{step}\n  look: {{at: 5min, who: homes, do: ping, every: 1min}}");
    let many = Run::new(&homes(400, &steps, 10));
    for number in 1..=20 {
        let phone = format!("homes-{number}");
        let mut others = many.of(&phone);
        others.retain(|(_, word)| *word != "other");
        assert_eq!(few.of(&phone), others);
        assert!(others.len() > 5, "{others:?}");
    }
}

/// A step with `for` holds the average back. After that, those are there who should be.
#[test]
fn a_power_cut_holds_the_average_back() {
    let steps = "  life: {at: 1s, who: homes, do: keep_online, average: \"60%\", stay: 30min}
  dark: {at: 5h, who: homes, do: vanish, for: 1h}";
    let run = Run::new(&homes(2000, steps, 10));
    let [dark, light] = [5 * HOUR, 6 * HOUR];
    let after = |told: &&&Told| told.at >= dark;
    let told = run.of_group("homes");
    let told: Vec<_> = told.iter().filter(after).collect();
    let vanish = Message::Command(Command::Vanish { keeps_keys: false });
    assert!(
        told[..2000]
            .iter()
            .all(|told| told.at == dark && told.message == vanish)
    );
    assert!(told[2000].at >= light, "{:?}", told[2000]);
    // Nobody is there at first.
    let mut there: BTreeSet<&str> = BTreeSet::new();
    let mut at_once = 0;
    for told in &told[2000..] {
        if told.message == Message::Command(Command::Register) {
            assert!(there.insert(&told.phone), "{told:?}");
        } else {
            assert!(there.remove(&*told.phone), "{told:?}");
        }
        if told.at == light {
            assert_eq!(told.step, "dark");
            at_once = there.len();
        }
    }
    for found in [at_once, there.len()] {
        assert!((1110..=1290).contains(&found), "{found}");
    }
}

/// It registers again once it is done, because its average wants it there. Or it leaves.
#[test]
fn a_phone_goes_back_to_its_average_after_it_misbehaved() {
    let steps = "  life: {at: 1s, who: homes, do: keep_online, average: \"50%\", stay: 1h}
  bad: {at: 1h, who: homes, do: flood, every: 1s, times: 600}";
    let run = Run::new(&homes(200, steps, 2));
    let mut found = BTreeMap::<_, usize>::new();
    for number in 1..=200 {
        let told = run.of(&format!("homes-{number}"));
        let bad = told
            .iter()
            .position(|(_, word)| *word == "misbehave")
            .unwrap();
        let (at, word) = told[bad + 1];
        assert_eq!(at, 4_200_000);
        *found.entry(word).or_default() += 1;
    }
    let [back, away] = ["register", "deregister"].map(|word| found[word]);
    assert_eq!(back + away, 200);
    assert!((70..=130).contains(&back), "{back}");
}

/// Changing this value changes every run with an average, so do it only on purpose and say so
/// in the changelog.
#[test]
fn an_average_gives_the_same_times_in_every_version() {
    let step = "  life: {at: 1s, who: homes, do: keep_online, average: \"40%\", stay: 10min}";
    let run = Run::new(&homes(5, step, 1));
    let first: Vec<_> = run
        .told
        .iter()
        .filter(|told| told.at > Duration::from_secs(1))
        .take(4)
        .map(|told| (told.at.as_nanos(), &*told.phone))
        .collect();
    let expected = [
        (4_512_346_090, "homes-3"),
        (213_647_240_543, "homes-2"),
        (403_805_891_356, "homes-5"),
        (573_297_504_011, "homes-1"),
    ];
    assert_eq!(first, expected);
}
