//! Sync: the repair rules, and convergence of any set of devices.

use jiff::tz::TimeZone;
use proptest::prelude::*;
use snip_core::{
    model::Record,
    ops,
    relay::{Relay, RelayError},
    sync, timer, Config, Ctx, Store,
};

const MIN: i64 = 60_000;
const T0: i64 = 1_795_000_000_000;

fn ctx(now: i64) -> Ctx {
    Ctx::new(now, TimeZone::UTC, Config::default())
}

fn sync_once(device: &Store, relay: &mut Relay, now: i64) -> sync::Outcome {
    let request = sync::request(device).unwrap();
    let response = relay.sync(&request, now).unwrap();
    sync::complete(device, now, &request, &response).unwrap()
}

/// Every record a device holds, tombstones and stamps included.
fn dump(s: &Store) -> Vec<Record> {
    let mut records: Vec<Record> = Vec::new();
    records.extend(s.entries_all().unwrap().into_iter().map(Record::Entry));
    records.extend(s.intervals_all().unwrap().into_iter().map(Record::Interval));
    records.extend(s.goals_all().unwrap().into_iter().map(Record::Goal));
    records.push(Record::State(s.state().unwrap()));
    records
}

fn settle(devices: &[Store], relay: &mut Relay, now: i64) {
    for _ in 0..4 {
        for device in devices {
            sync_once(device, relay, now);
        }
    }
}

#[test]
fn a_new_device_receives_everything() {
    let mut relay = Relay::memory().unwrap();
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    let entry = ops::add_entry(&a, &ctx(T0), "guitar", &["music".into()], None).unwrap();
    timer::start(&a, &ctx(T0), &entry, None).unwrap();
    assert_eq!(sync_once(&a, &mut relay, T0), sync::Outcome { pushed: 3, pulled: 0 });
    assert_eq!(sync_once(&b, &mut relay, T0 + 1).pulled, 3);
    assert_eq!(dump(&a), dump(&b));
    // Nothing left to move.
    assert_eq!(sync_once(&a, &mut relay, T0 + 2), sync::Outcome::default());
    assert_eq!(sync_once(&b, &mut relay, T0 + 2), sync::Outcome::default());
}

#[test]
fn two_running_timers_the_later_start_wins() {
    let mut relay = Relay::memory().unwrap();
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    let guitar = ops::add_entry(&a, &ctx(T0), "guitar", &[], None).unwrap();
    let book = ops::add_entry(&a, &ctx(T0), "book", &[], None).unwrap();
    settle(&[a, b], &mut relay, T0);
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    settle(&[Store::memory().unwrap()], &mut relay, T0);
    sync_once(&a, &mut relay, T0);
    sync_once(&b, &mut relay, T0);

    timer::start(&a, &ctx(T0 + 10 * MIN), &guitar, None).unwrap();
    timer::start(&b, &ctx(T0 + 25 * MIN), &book, None).unwrap();
    settle(&[a, b], &mut relay, T0 + 30 * MIN);

    let c = Store::memory().unwrap();
    sync_once(&c, &mut relay, T0 + 31 * MIN);
    let intervals = c.intervals().unwrap();
    assert_eq!(intervals.len(), 2);
    assert_eq!((intervals[0].start, intervals[0].end), (T0 + 10 * MIN, Some(T0 + 25 * MIN)));
    assert_eq!((intervals[1].start, intervals[1].end), (T0 + 25 * MIN, None));
    assert_eq!(c.state().unwrap().current_entry_id, Some(book.id));
}

#[test]
fn intervals_of_a_deleted_entry_are_deleted() {
    let mut relay = Relay::memory().unwrap();
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    let guitar = ops::add_entry(&a, &ctx(T0), "guitar", &[], None).unwrap();
    sync_once(&a, &mut relay, T0);
    sync_once(&b, &mut relay, T0);

    ops::delete_entry(&a, &ctx(T0 + MIN), &guitar.id).unwrap();
    // b has not heard yet and keeps tracking.
    timer::start(&b, &ctx(T0 + 2 * MIN), &guitar, None).unwrap();
    let devices = [a, b];
    settle(&devices, &mut relay, T0 + 3 * MIN);
    for device in &devices {
        assert!(device.intervals().unwrap().is_empty());
        assert!(device.entries().unwrap().is_empty());
        assert_eq!(device.state().unwrap().current_entry_id, None);
    }
    assert_eq!(dump(&devices[0]), dump(&devices[1]));
}

#[test]
fn offline_overlaps_are_kept_and_duplicate_names_get_a_suffix() {
    let mut relay = Relay::memory().unwrap();
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    let on_a = ops::add_entry(&a, &ctx(T0), "guitar", &[], None).unwrap();
    let on_b = ops::add_entry(&b, &ctx(T0 + 1), "guitar", &[], None).unwrap();
    ops::add_interval(&a, &ctx(T0 + 60 * MIN), &on_a.id, T0, T0 + 30 * MIN).unwrap();
    ops::add_interval(&b, &ctx(T0 + 60 * MIN), &on_b.id, T0 + 10 * MIN, T0 + 40 * MIN).unwrap();
    let devices = [a, b];
    settle(&devices, &mut relay, T0 + 61 * MIN);

    assert_eq!(dump(&devices[0]), dump(&devices[1]));
    let entries = devices[0].entries().unwrap();
    let mut slugs: Vec<(&str, &str)> = entries.iter().map(|e| (e.id.as_str(), e.slug.as_str())).collect();
    slugs.sort();
    assert_eq!(slugs.iter().map(|s| s.1).collect::<Vec<_>>(), vec!["guitar", "guitar-2"]);
    let intervals = devices[0].intervals().unwrap();
    assert_eq!(intervals.len(), 2);
    assert_eq!(snip_core::stats::conflicts(&intervals, T0 + 61 * MIN).len(), 2);

    // `entry merge` is how the two are combined.
    ops::merge_entries(&devices[0], &ctx(T0 + 62 * MIN), &on_b.id, &on_a.id).unwrap();
    settle(&devices, &mut relay, T0 + 63 * MIN);
    assert_eq!(devices[1].entries().unwrap().len(), 1);
    assert_eq!(devices[1].intervals_of(&on_a.id).unwrap().len(), 2);
}

#[test]
fn a_slow_clock_does_not_lose_fresh_writes() {
    let mut relay = Relay::memory().unwrap();
    let (fast, slow) = (Store::memory().unwrap(), Store::memory().unwrap());
    let entry = ops::add_entry(&fast, &ctx(T0), "guitar", &[], None).unwrap();
    sync_once(&fast, &mut relay, T0);
    // The slow device's clock is an hour behind, but it has seen fast's stamp.
    sync_once(&slow, &mut relay, T0);
    let edit = ops::EntryEdit { name: Some("bass".into()), add_tags: vec![], remove_tags: vec![], notes_dir: None };
    ops::edit_entry(&slow, &ctx(T0 - 60 * MIN), &entry.id, edit).unwrap();
    let devices = [fast, slow];
    settle(&devices, &mut relay, T0 + MIN);
    assert_eq!(devices[0].entries().unwrap()[0].name, "bass");
}

#[test]
fn the_relay_refuses_bad_clocks_and_protocols() {
    let mut relay = Relay::memory().unwrap();
    let a = Store::memory().unwrap();
    ops::add_entry(&a, &ctx(T0 + 60 * MIN), "guitar", &[], None).unwrap();
    let mut request = sync::request(&a).unwrap();
    assert!(matches!(relay.sync(&request, T0), Err(RelayError::ClockAhead { minutes: 60 })));
    assert!(relay.sync(&request, T0 + 55 * MIN).is_ok());
    request.protocol = 2;
    let error = relay.sync(&request, T0).unwrap_err();
    assert!(error.to_string().contains("upgrade the server"), "{error}");
    request.protocol = 0;
    assert_eq!(relay.sync(&request, T0).unwrap_err().code(), "upgrade_client");
}

#[derive(Clone, Debug)]
enum Op {
    Add(usize),
    Start(usize),
    Pause,
    Resume,
    Stop,
    Delete(usize),
    Rename(usize, usize),
    Merge(usize, usize),
    Sync,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..4usize).prop_map(Op::Add),
        4 => (0..6usize).prop_map(Op::Start),
        2 => Just(Op::Pause),
        2 => Just(Op::Resume),
        2 => Just(Op::Stop),
        1 => (0..6usize).prop_map(Op::Delete),
        1 => (0..6usize, 0..4usize).prop_map(|(e, n)| Op::Rename(e, n)),
        1 => (0..6usize, 0..6usize).prop_map(|(a, b)| Op::Merge(a, b)),
        3 => Just(Op::Sync),
    ]
}

const NAMES: [&str; 4] = ["guitar", "book", "run", "write"];

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// Whatever three devices do, in whatever order they sync, with clocks
    /// that disagree, they end in the same state and inside the timer rules.
    #[test]
    fn devices_converge(steps in prop::collection::vec((0..3usize, op(), 0..90i64), 1..60), skews in [-30..30i64, -30..30i64, -30..30i64]) {
        let mut relay = Relay::memory().unwrap();
        let devices = [Store::memory().unwrap(), Store::memory().unwrap(), Store::memory().unwrap()];
        let mut real = T0;
        for (who, op, wait) in steps {
            real += wait * MIN / 3;
            let device = &devices[who];
            let c = ctx(real + skews[who] * MIN / 10);
            let entries = device.entries().unwrap();
            let pick = |i: usize| entries.get(i % entries.len().max(1));
            // Errors are fine here: the rules refusing something is a rule working.
            let _ = match op {
                Op::Add(name) => ops::add_entry(device, &c, NAMES[name], &[], None).map(|_| ()),
                Op::Start(e) => pick(e).map_or(Ok(()), |e| timer::start(device, &c, e, None).map(|_| ())),
                Op::Pause => timer::pause(device, &c),
                Op::Resume => timer::resume(device, &c),
                Op::Stop => timer::stop(device, &c, None),
                Op::Delete(e) => pick(e).map_or(Ok(()), |e| ops::delete_entry(device, &c, &e.id).map(|_| ())),
                Op::Rename(e, name) => pick(e).map_or(Ok(()), |e| {
                    let edit = ops::EntryEdit { name: Some(NAMES[name].into()), add_tags: vec![], remove_tags: vec![], notes_dir: None };
                    ops::edit_entry(device, &c, &e.id, edit).map(|_| ())
                }),
                Op::Merge(a, b) => match (pick(a), pick(b)) {
                    (Some(a), Some(b)) => ops::merge_entries(device, &c, &a.id, &b.id).map(|_| ()),
                    _ => Ok(()),
                },
                Op::Sync => { sync_once(device, &mut relay, real); Ok(()) }
            };
        }
        settle(&devices, &mut relay, real + 60 * MIN);

        let first = dump(&devices[0]);
        prop_assert_eq!(&first, &dump(&devices[1]));
        prop_assert_eq!(&first, &dump(&devices[2]));
        for device in &devices {
            prop_assert!(device.dirty().unwrap().is_empty());
            let entries = device.entries().unwrap();
            let intervals = device.intervals().unwrap();
            prop_assert!(intervals.iter().filter(|i| i.end.is_none()).count() <= 1);
            prop_assert!(intervals.iter().all(|i| entries.iter().any(|e| e.id == i.entry_id)));
            prop_assert!(intervals.iter().all(|i| i.end.is_none_or(|end| end >= i.start)));
            let state = device.state().unwrap();
            if let Some(open) = device.open_interval().unwrap() {
                prop_assert_eq!(state.current_entry_id.as_ref(), Some(&open.entry_id));
            }
            if let Some(current) = &state.current_entry_id {
                prop_assert!(entries.iter().any(|e| &e.id == current));
            }
        }
    }
}

#[test]
fn the_void_started_on_two_devices_is_one_entry() {
    let mut relay = Relay::memory().unwrap();
    let (a, b) = (Store::memory().unwrap(), Store::memory().unwrap());
    let on_a = ops::void_entry(&a, &ctx(T0)).unwrap();
    timer::start(&a, &ctx(T0), &on_a, None).unwrap();
    let on_b = ops::void_entry(&b, &ctx(T0 + MIN)).unwrap();
    timer::start(&b, &ctx(T0 + MIN), &on_b, None).unwrap();
    let devices = [a, b];
    settle(&devices, &mut relay, T0 + 2 * MIN);
    assert_eq!(dump(&devices[0]), dump(&devices[1]));
    let entries = devices[0].entries().unwrap();
    assert_eq!(entries.iter().map(|e| e.slug.as_str()).collect::<Vec<_>>(), vec!["void"]);
    assert_eq!(devices[0].intervals().unwrap().len(), 2);
}

#[test]
fn a_relay_that_lost_its_data_is_refilled() {
    let mut relay = Relay::memory().unwrap();
    let a = Store::memory().unwrap();
    let guitar = ops::add_entry(&a, &ctx(T0), "guitar", &[], None).unwrap();
    ops::add_interval(&a, &ctx(T0), &guitar.id, T0 - 60 * MIN, T0 - 30 * MIN).unwrap();
    sync_once(&a, &mut relay, T0);
    assert!(a.dirty().unwrap().is_empty());

    // The relay comes back empty. The first round notices, the second refills it.
    let mut relay = Relay::memory().unwrap();
    assert_eq!(sync_once(&a, &mut relay, T0 + MIN), sync::Outcome::default());
    assert_eq!(sync_once(&a, &mut relay, T0 + MIN).pushed, 2);
    let b = Store::memory().unwrap();
    sync_once(&b, &mut relay, T0 + 2 * MIN);
    assert_eq!(dump(&a), dump(&b));
    // And it stays quiet afterwards.
    assert_eq!(sync_once(&a, &mut relay, T0 + 3 * MIN), sync::Outcome::default());

    // A relay too old to name itself is still caught by its cursor going backwards.
    let mut request = sync::request(&a).unwrap();
    request.cursor = 50;
    let old_style = sync::SyncResponse { cursor: 0, changes: vec![], epoch: None };
    sync::complete(&a, T0 + 4 * MIN, &request, &old_style).unwrap();
    assert_eq!(a.dirty().unwrap().len(), 2);
}
