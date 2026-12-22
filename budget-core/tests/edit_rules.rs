//! What an edit may and may not change: earlier transactions stay, nothing disappears unasked, and a
//! loan never adds up to more than its principal.
use budget_core::commands::*;
use budget_core::{BudgetDb, Cal, Field, Payment, END_MODE_DATE, END_MODE_INDEFINITE, END_MODE_LOAN_PAID, END_MODE_N_PAYS, FLAG_NONE, FLAG_PAID};

const FROM: i32 = 20251201;
const TO: i32 = 20270131;

fn budget(today: i32) -> BudgetDb { BudgetDb::new_with_today(&Cal::from_int(20260101), 14, false, today) }

fn monthly(start: i32, name: &str, amount: f64) -> Payment {
    let mut p = Payment::new(start);
    p.description = name.into();
    p.amount = amount;
    p.set_end_mode(END_MODE_INDEFINITE);
    p
}

/// Every transaction in the window as (date, name, amount); disabled ones are marked.
fn shown(db: &mut BudgetDb) -> Vec<(i32, String, f64)> {
    let mut all = Vec::new();
    let mut day = Cal::from_int(FROM);
    while day.get() <= TO {
        let found: Vec<(usize, f64)> = db.get_day(&day).map(|d| d.transactions.iter().map(|t| (t.pmt, t.amount)).collect()).unwrap_or_default();
        for (i, amount) in found {
            let p = &db.payments[i];
            all.push((day.get(), format!("{}{}", p.description, if p.disabled { " (off)" } else { "" }), amount));
        }
        day.add(Field::Day, 1);
    }
    all
}
fn dates(db: &mut BudgetDb, from: i32, to: i32) -> Vec<i32> { shown(db).iter().map(|t| t.0).filter(|d| (from..=to).contains(d)).collect() }

// ---------- "this date and later" ----------

#[test]
fn moving_a_series_earlier_from_a_date_keeps_that_dates_payment() {
    // The phone sends the opened occurrence's new date; the desktop the series' new start.
    for start in [20260203, 20260103] {
        let mut db = budget(20260110);
        let id = put_payment(&mut db, monthly(20260105, "Rent", -1000.0), None).unwrap();
        let mut edited = db.payments[0].clone();
        edited.start_date = start;
        apply_payment(&mut db, edited, Some(id), Some(20260205)).unwrap();
        assert_eq!(dates(&mut db, 20260101, 20260430), [20260105, 20260203, 20260303, 20260403], "start {start}");
    }
}

#[test]
fn moving_a_series_later_or_by_whole_periods_from_a_date_still_works() {
    for (start, want) in [(20260208, [20260105, 20260208, 20260308]), (20260120, [20260105, 20260220, 20260320]), (20250105, [20260105, 20260205, 20260305])] {
        let mut db = budget(20260110);
        let id = put_payment(&mut db, monthly(20260105, "Rent", -1000.0), None).unwrap();
        let mut edited = db.payments[0].clone();
        edited.start_date = start;
        apply_payment(&mut db, edited, Some(id), Some(20260205)).unwrap();
        assert_eq!(dates(&mut db, 20260101, 20260331), want, "start {start}");
    }
    // Weekly from 5 January, opened on 2 February: a start one week later is the same weekday again.
    let mut db = budget(20260110);
    let mut weekly = monthly(20260105, "Class", -20.0);
    weekly.freq_type = 'w';
    let id = put_payment(&mut db, weekly, None).unwrap();
    let mut edited = db.payments[0].clone();
    edited.start_date = 20260112;
    apply_payment(&mut db, edited, Some(id), Some(20260202)).unwrap();
    assert_eq!(dates(&mut db, 20260101, 20260216), [20260105, 20260112, 20260119, 20260126, 20260202, 20260209, 20260216]);
}

#[test]
fn a_new_weekly_rhythm_from_a_date_starts_on_the_date_chosen() {
    let mut db = budget(20260110);
    let id = put_payment(&mut db, monthly(20260105, "Allowance", -40.0), None).unwrap();
    let mut edited = db.payments[0].clone();
    edited.start_date = 20260203;
    edited.freq_type = 'w';
    apply_payment(&mut db, edited, Some(id), Some(20260205)).unwrap();
    assert_eq!(dates(&mut db, 20260101, 20260217), [20260105, 20260203, 20260210, 20260217]);
}

#[test]
fn an_edit_from_a_date_leaves_dated_transactions_before_it_alone() {
    // The 31st: a split at the end of February keeps 28 February as a dated amount before the new start.
    let mut db = budget(20260110);
    let id = put_payment(&mut db, monthly(20260131, "Rent", -1000.0), None).unwrap();
    let mut edited = db.payments[0].clone();
    edited.amount = -1100.0;
    let later = apply_payment(&mut db, edited, Some(id), Some(20260228)).unwrap();
    let before = shown(&mut db);
    let mut edited = db.payments[db.get_by_id(later).unwrap()].clone();
    edited.description = "Rent, new landlord".into();
    edited.disabled = true;
    apply_payment(&mut db, edited, Some(later), Some(20260331)).unwrap();
    let after = shown(&mut db);
    let early = |all: &[(i32, String, f64)]| all.iter().filter(|t| t.0 < 20260331).cloned().collect::<Vec<_>>();
    assert_eq!(early(&before), early(&after));
    assert_eq!(after.iter().find(|t| t.0 == 20260331).unwrap().1, "Rent, new landlord (off)");
    assert_eq!(before.len(), after.len());
}

#[test]
fn renaming_from_a_moved_last_payment_renames_only_that_one() {
    let mut db = budget(20260102);
    let mut gym = monthly(20260105, "Gym", -50.0);
    gym.set_end_mode(END_MODE_N_PAYS);
    gym.n_pays = 3;
    let id = put_payment(&mut db, gym, None).unwrap();
    move_transaction(&mut db, id, 20260305, 20260310, -50.0).unwrap();
    let mut edited = db.payments[0].clone();
    edited.description = "Gym, final month".into();
    apply_payment(&mut db, edited, Some(id), Some(20260310)).unwrap();
    assert_eq!(shown(&mut db), [(20260105, "Gym".into(), -50.0), (20260205, "Gym".into(), -50.0), (20260310, "Gym, final month".into(), -50.0)]);
}

#[test]
fn a_flexible_payment_split_today_stays_on_today() {
    let mut db = budget(20260717);
    let mut fuel = monthly(20251231, "Fuel", -100.0);
    fuel.set_tentative(true);
    let id = put_payment(&mut db, fuel, None).unwrap();
    assert!(dates(&mut db, 20260630, 20260730).contains(&20260717));
    let mut edited = db.payments[0].clone();
    edited.amount = -120.0;
    apply_payment(&mut db, edited, Some(id), Some(20260717)).unwrap();
    assert_eq!(dates(&mut db, 20260601, 20260730), [20260717]);
    assert_eq!(shown(&mut db).iter().find(|t| t.0 == 20260717).unwrap().2, -120.0);
}

// ---------- loans ----------

fn loan() -> (BudgetDb, i32) {
    let mut db = budget(20261015);
    let mut p = monthly(20260105, "Loan", -100.0);
    p.set_end_mode(END_MODE_LOAN_PAID);
    p.loan_amount = 1000.0;
    let id = put_payment(&mut db, p, None).unwrap();
    (db, id)
}

#[test]
fn a_loan_payment_larger_than_what_is_owed_by_then_is_refused() {
    let (mut db, id) = loan();
    let before = shown(&mut db);
    for (date, amount) in [(20261005, -150.0), (20260805, -500.0)] {
        let error = change_transaction(&mut db, id, date, amount, "", FLAG_NONE).unwrap_err();
        assert!(error.contains("owed"), "{error}");
        assert_eq!(shown(&mut db), before, "a refused edit changes nothing");
    }
    // What is still owed on 5 August is 300.
    change_transaction(&mut db, id, 20260805, -300.0, "", FLAG_PAID).unwrap();
    assert_eq!(dates(&mut db, FROM, TO).len(), 8);
    let (mut db, id) = loan();
    change_transaction(&mut db, id, 20260305, -40.0, "", FLAG_NONE).unwrap();
    assert_eq!(shown(&mut db).iter().map(|t| t.2).sum::<f64>(), -1000.0, "a smaller payment is made up at the end");
}

#[test]
fn a_loan_cannot_carry_changed_amounts_forward() {
    let mut db = budget(20260101);
    let mut p = monthly(20260105, "Loan", -300.0);
    p.set_end_mode(END_MODE_LOAN_PAID);
    p.loan_amount = 1000.0;
    p.set_sticky(true);
    assert!(put_payment(&mut db, p.clone(), None).unwrap_err().contains("loan"));
    // An older file may hold both: it stays editable and pays back exactly the principal.
    db.add(p);
    assert_eq!(shown(&mut db).iter().map(|t| t.2).collect::<Vec<_>>(), [-300.0, -300.0, -300.0, -100.0]);
    let id = db.payments[0].id;
    let mut edited = db.payments[0].clone();
    edited.description = "Car loan".into();
    put_payment(&mut db, edited, Some(id)).unwrap();
}

// ---------- moving, deleting and restoring one date ----------

#[test]
fn a_payment_moved_away_and_back_is_an_ordinary_one_again() {
    for sticky in [false, true] {
        let mut db = budget(20260102);
        let mut p = monthly(20260101, "Rent", -100.0);
        p.set_sticky(sticky);
        let id = put_payment(&mut db, p, None).unwrap();
        move_transaction(&mut db, id, 20260201, 20260205, -100.0).unwrap();
        move_transaction(&mut db, id, 20260205, 20260201, -100.0).unwrap();
        assert!(db.payments[0].opt.is_empty(), "sticky {sticky}: {:?}", db.payments[0].opt);
        // Moved twice, it leaves a marker only on its scheduled day.
        move_transaction(&mut db, id, 20260201, 20260205, -100.0).unwrap();
        move_transaction(&mut db, id, 20260205, 20260207, -100.0).unwrap();
        assert_eq!(db.payments[0].opt.iter().map(|o| (o.date, o.deleted)).collect::<Vec<_>>(), [(20260201, true), (20260207, false)]);
        assert_eq!(dates(&mut db, 20260101, 20260331), [20260101, 20260207, 20260301]);
    }
    // A changed amount goes back as the changed amount.
    let mut db = budget(20260102);
    let id = put_payment(&mut db, monthly(20260101, "Rent", -100.0), None).unwrap();
    change_transaction(&mut db, id, 20260201, -130.0, "", FLAG_NONE).unwrap();
    move_transaction(&mut db, id, 20260201, 20260205, -130.0).unwrap();
    move_transaction(&mut db, id, 20260205, 20260201, -130.0).unwrap();
    assert_eq!(shown(&mut db)[1], (20260201, "Rent".into(), -130.0));
}

#[test]
fn deleting_a_moved_payment_leaves_one_place_to_restore_it() {
    let mut db = budget(20260102);
    let id = put_payment(&mut db, monthly(20260101, "Rent", -100.0), None).unwrap();
    move_transaction(&mut db, id, 20260201, 20260205, -100.0).unwrap();
    delete(&mut db, id, Some(20260205)).unwrap();
    assert_eq!(dates(&mut db, 20260101, 20260331), [20260101, 20260301]);
    assert!(db.get_day(&Cal::from_int(20260205)).unwrap().restorable.is_empty(), "nothing could come back there");
    restore(&mut db, id, 20260201).unwrap();
    assert_eq!(dates(&mut db, 20260101, 20260331), [20260101, 20260201, 20260301]);
}

#[test]
fn a_restored_payment_is_still_paid() {
    let mut db = budget(20260102);
    let id = put_payment(&mut db, monthly(20260101, "Rent", -100.0), None).unwrap();
    change_transaction(&mut db, id, 20260201, -100.0, "", FLAG_PAID).unwrap();
    delete(&mut db, id, Some(20260201)).unwrap();
    restore(&mut db, id, 20260201).unwrap();
    assert_eq!(db.payments[0].get_flag(20260201), FLAG_PAID);
}

#[test]
fn an_edit_replaces_every_saved_amount_of_its_date() {
    let mut db = budget(20260102);
    let mut p = monthly(20260101, "Rent", -100.0);
    p.add_custom_amount(20260201, -110.0);
    p.add_custom_amount(20260201, -120.0);
    db.add(p);
    let id = db.payments[0].id;
    change_transaction(&mut db, id, 20260201, -150.0, "", FLAG_NONE).unwrap();
    assert_eq!(shown(&mut db)[1].2, -150.0);
    assert_eq!(db.payments[0].opt.len(), 1);
}

// ---------- ending a payment ----------

#[test]
fn ending_a_payment_keeps_every_transaction_up_to_the_date() {
    let shapes: [(&str, fn(&mut Payment)); 7] = [
        ("monthly", |_| {}), ("weekdays only", |p| p.set_no_weekends(true)), ("weekly", |p| p.freq_type = 'w'),
        ("counted", |p| { p.set_end_mode(END_MODE_N_PAYS); p.n_pays = 9 }), ("until a date", |p| { p.set_end_mode(END_MODE_DATE); p.end_date = 20261001 }),
        ("loan", |p| { p.set_end_mode(END_MODE_LOAN_PAID); p.loan_amount = 700.0 }),
        ("adjusted", |p| { p.set_custom_amount(20260615, -70.0); p.set_no_transaction(20260331); p.set_note(20260228, Some("kept")) }),
    ];
    for (name, shape) in shapes {
        let mut db = budget(20260110);
        let mut p = monthly(20260131, "Club", -100.0);
        shape(&mut p);
        let id = put_payment(&mut db, p, None).unwrap();
        let before = shown(&mut db);
        for cut in [2, 1] {
            let last = before[cut].0;
            end_payment(&mut db, id, last).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(shown(&mut db), before[..=cut], "{name} ended after {last}");
        }
        assert!(end_payment(&mut db, id, before[1].0).unwrap_err().contains("no transactions after"), "{name}");
    }
}

#[test]
fn a_name_used_both_ways_is_explained() {
    let mut db = budget(20260110);
    let mut food = monthly(20260131, "Market", -100.0);
    food.category = Some("Groceries".into());
    put_payment(&mut db, food.clone(), None).unwrap();
    let clash = put_payment(&mut db, monthly(20260131, "Groceries", -100.0), None).unwrap_err();
    assert!(clash.contains("“Groceries” is already the name of a category"), "{clash}");
    food.description = "Baker".into();
    food.category = Some("Market".into());
    let clash = put_payment(&mut db, food, None).unwrap_err();
    assert!(clash.contains("“Market” is already the name of a payment"), "{clash}");
}

#[test]
fn one_time_from_a_later_date_keeps_that_payment_alone() {
    let mut db = budget(20260315);
    let id = put_payment(&mut db, monthly(20260115, "Gym", -40.0), None).unwrap();
    let mut edited = db.payments[0].clone();
    edited.set_end_mode(END_MODE_N_PAYS);
    edited.n_pays = 1;
    edited.start_date = 20260415;
    apply_payment(&mut db, edited, Some(id), Some(20260415)).unwrap();
    assert_eq!(shown(&mut db).iter().map(|t| t.0).collect::<Vec<_>>(), [20260115, 20260215, 20260315, 20260415]);
}

// ---------- random schedules ----------

/// A small repeatable generator (splitmix64), so a failure names a seed that reproduces it.
struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
    fn one_in(&mut self, n: u64) -> bool { self.below(n) == 0 }
    fn pick<T: Copy>(&mut self, from: &[T]) -> T { from[self.below(from.len() as u64) as usize] }
}

fn random_payment(r: &mut Random) -> Payment {
    let mut start = Cal::from_int(20260101);
    start.add(Field::Day, r.below(120) as i32);
    let mut p = monthly(start.get(), "P", -100.0);
    p.freq_type = r.pick(&['m', 'm', 'm', 'w', 'W', 'L']);
    p.frequency = if p.freq_type == 'W' { 1 } else { r.pick(&[1, 1, 2]) };
    if p.freq_type == 'L' { p.start_date = Cal::from_int(p.start_date).add(Field::LastWeekday, 0).get(); }
    p.set_no_weekends(r.one_in(3));
    p.set_early_pay(r.one_in(4));
    p.set_sticky(r.one_in(4));
    match r.below(4) {
        0 => { p.set_end_mode(END_MODE_N_PAYS); p.n_pays = 3 + r.below(9) as i32 }
        1 => { p.set_end_mode(END_MODE_DATE); p.end_date = 20260900 + 1 + r.below(28) as i32 }
        2 if !p.is_sticky() => { p.set_end_mode(END_MODE_LOAN_PAID); p.loan_amount = 330.0 + 100.0 * r.below(6) as f64 }
        _ => {}
    }
    p
}

#[test]
fn random_edits_keep_what_they_promise() {
    let mut done = [0; 6];
    for seed in 0..1500 {
        let r = &mut Random(seed);
        let mut db = budget(20260315);
        let Ok(id) = put_payment(&mut db, random_payment(r), None) else { continue };
        // Some history first: a changed amount, a skipped date, a moved one.
        for _ in 0..r.below(3) {
            let all = shown(&mut db);
            if all.is_empty() { break; }
            let (date, _, amount) = all[r.below(all.len() as u64) as usize].clone();
            match r.below(3) {
                0 => { let _ = change_transaction(&mut db, id, date, -77.0, "note", FLAG_NONE); }
                1 => { let _ = delete(&mut db, id, Some(date)); }
                _ => { let mut to = Cal::from_int(date); to.add(Field::Day, 1 + r.below(4) as i32); let _ = move_transaction(&mut db, id, date, to.get(), amount); }
            }
        }
        let text = db.to_text(None).unwrap();
        let before = shown(&mut db);
        if before.len() < 3 { continue; }
        let at = r.below(before.len() as u64 - 1) as usize;
        let date = before[at].0;
        let loan = db.payments[0].end_mode() == END_MODE_LOAN_PAID;
        let what = format!("seed {seed}, {date}, {text}");
        let mut edited = db.payments[0].clone();
        match r.below(5) {
            0 => {
                edited.description = "Q".into();
                if apply_payment(&mut db, edited, Some(id), Some(date)).is_ok() {
                    let after = shown(&mut db);
                    let want: Vec<_> = before.iter().map(|t| (t.0, if t.0 < date { "P" } else { "Q" }.to_string(), t.2)).collect();
                    assert_eq!(after, want, "rename: {what}");
                    done[0] += 1;
                }
            }
            1 => {
                edited.amount = -90.0;
                if apply_payment(&mut db, edited, Some(id), Some(date)).is_ok() {
                    let after = shown(&mut db);
                    assert_eq!(before[..at], after[..at], "amount: {what}");
                    if !loan { assert_eq!(before.iter().map(|t| t.0).collect::<Vec<_>>(), after.iter().map(|t| t.0).collect::<Vec<_>>(), "amount: {what}"); }
                    done[1] += 1;
                }
            }
            2 if matches!(edited.freq_type, 'm' | 'w') && edited.option_by_date(date).is_none() && !loan => {
                // The phone's form: the date's own new day, a little earlier or later.
                let mut start = Cal::from_int(date);
                start.add(Field::Day, r.pick(&[-2, -1, 1, 2]));
                edited.start_date = start.get();
                edited.set_no_weekends(false);
                if apply_payment(&mut db, edited, Some(id), Some(date)).is_ok() {
                    let after = shown(&mut db);
                    let kept = before.iter().filter(|t| t.0 < date).count();
                    assert_eq!(before[..kept], after[..kept], "move the series: {what}");
                    assert!(after.iter().any(|t| t.0 == start.get()), "the moved payment is on {}: {what}", start.get());
                    done[2] += 1;
                }
            }
            3 => {
                let mut to = Cal::from_int(date);
                to.add(Field::Day, 1 + r.below(5) as i32);
                if move_transaction(&mut db, id, date, to.get(), before[at].2) == Ok(true) {
                    move_transaction(&mut db, id, to.get(), date, before[at].2).unwrap_or_else(|e| panic!("{e} {what}"));
                    assert_eq!(shown(&mut db), before, "there and back: {what}");
                    done[3] += 1;
                }
            }
            4 if !loan => {
                let regular = db.payments[0].option_by_date(date).is_none();
                if delete(&mut db, id, Some(date)).is_ok() {
                    let without: Vec<_> = before.iter().filter(|t| t.0 != date).cloned().collect();
                    assert_eq!(shown(&mut db), without, "delete: {what}");
                    if regular {
                        restore(&mut db, id, date).unwrap();
                        assert_eq!(shown(&mut db).iter().map(|t| t.0).collect::<Vec<_>>(), before.iter().map(|t| t.0).collect::<Vec<_>>(), "restore: {what}");
                    }
                    done[4] += 1;
                }
            }
            _ => {
                if end_payment(&mut db, id, date).is_ok() {
                    assert_eq!(shown(&mut db), before[..=at], "end: {what}");
                    done[5] += 1;
                }
            }
        }
        // Whatever was applied is a budget that saves and opens again as it was.
        let after = shown(&mut db);
        let saved = db.to_text(None).unwrap();
        let loaded = budget_core::bgt::load_str(&saved, 20260101, None).unwrap_or_else(|l| panic!("{} {what}", l.log));
        let mut again = BudgetDb::from_loaded(loaded, &Cal::from_int(20260101), 14, false);
        assert_eq!(shown(&mut again), after, "reopened: {what}");
    }
    assert!(done.iter().all(|n| *n > 60), "every kind of edit must be exercised: {done:?}");
}
