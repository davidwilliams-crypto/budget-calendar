//! Port of `BudgetDB` (window, day array, balances, adjustments, collection API) and `BudgetDay`.
//! Scheduling (`update`, `addPeriod`, loan schedule) lives in `schedule.rs`.

use crate::bgt;
use crate::date::{Cal, Field};
use crate::model::*;
use crate::numfmt::snap_to_cent;
use std::collections::HashSet;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Transaction {
    /// Index into `BudgetDb::payments`.
    pub pmt: usize,
    pub amount: f64,
    /// Running balance after this transaction.
    pub balance: f64,
    /// `SUFFIX_NONE`, `SUFFIX_ADJUSTED` (`'`) or `SUFFIX_LAST` (`*`).
    pub suffix: char,
}

#[derive(Clone, Debug, Default)]
pub struct BudgetDay {
    pub opening_balance: f64,
    pub closing_balance: f64,
    pub adjustment_diff: f64,
    pub closing_balance_adjusted: bool,
    pub transactions: Vec<Transaction>,
    /// Payments whose transaction on this day was deleted or moved away.
    pub restorable: Vec<usize>,
    /// Payments that had a scheduled transaction placed on this day (duplicates possible).
    pub regulars: Vec<usize>,
    /// `transactions` is in display order (see `sort_transactions`).
    sorted: bool,
}

impl BudgetDay {
    pub fn get(&self, pmt: usize) -> Option<&Transaction> { self.transactions.iter().find(|t| t.pmt == pmt) }
    pub fn get_mut(&mut self, pmt: usize) -> Option<&mut Transaction> { self.transactions.iter_mut().find(|t| t.pmt == pmt) }
    pub fn is_restorable(&self, pmt: usize) -> bool { self.restorable.contains(&pmt) }
    pub fn remove(&mut self, pmt: usize) -> bool {
        match self.transactions.iter().position(|t| t.pmt == pmt) {
            Some(i) => { self.transactions.remove(i); true }
            None => false,
        }
    }
    pub fn remove_restorable(&mut self, pmt: usize) -> bool {
        match self.restorable.iter().position(|&p| p == pmt) {
            Some(i) => { self.restorable.remove(i); true }
            None => false,
        }
    }
    pub fn remove_regular(&mut self, pmt: usize) -> bool {
        match self.regulars.iter().position(|&p| p == pmt) {
            Some(i) => { self.regulars.remove(i); true }
            None => false,
        }
    }
    pub fn unadjusted_balance(&self) -> f64 {
        if self.closing_balance_adjusted { self.closing_balance - self.adjustment_diff } else { self.closing_balance }
    }
    /// The closing balance as shown: exact, or to the nearest whole dollar.
    pub fn closing_balance_display(&self, exact: bool) -> f64 {
        crate::numfmt::balance_display(self.closing_balance, exact)
    }
}

/// Put a day's transactions in display order once after they change (`disabled` tells whether a
/// payment is disabled): enabled payments first, each group in `amount_order`.
fn sort_transactions(day: &mut BudgetDay, disabled: impl Fn(usize) -> bool) {
    if day.sorted { return; }
    if day.transactions.len() > 1 {
        day.transactions.sort_by(|a, b| {
            disabled(a.pmt).cmp(&disabled(b.pmt)).then_with(|| amount_order(a.amount, b.amount))
        });
    }
    day.sorted = true;
}

/// A stored date as `Cal::from_int` reads it: a stored 3000 or 202701 is a year or a month there, not
/// a day in the distant past.
fn norm(v: i32) -> i32 { Cal::from_int(v).get() }

/// Where a payment's first occurrence is actually placed: EARLY_PAY moves a weekend start to the prior Friday.
fn placed_start(p: &Payment) -> i32 {
    let start = Cal::from_int(p.start_date);
    let shown = p.shown_date(&start);
    if p.is_early_pay() && shown != start { shown.get() } else { start.get() }
}

#[derive(Clone, Debug, Default)]
pub struct BudgetDb {
    pub payments: Vec<Payment>,
    /// Container payment: `opt` = balance adjustments, `note` = day notes.
    pub adjustments: Payment,
    days: Vec<BudgetDay>,
    pub start_date: Cal,
    pub end_date: Cal,
    start_date_int: i32,
    end_date_int: i32,
    start_year: i32,
    y_offset: Vec<i32>,
    pub(crate) in_sync: bool,
    pub notes: String,
    pub version: String,
    pub update_count: i32,
    pub file_name: Option<String>,
    /// Process-start "today" (yyyymmdd) used by the tentative logic.
    pub today: i32,
    /// Monotonic native identity counter; deletion never makes an ID reusable.
    pub(crate) next_payment_id: i32,
}

impl BudgetDb {
    /// Empty database, rebuilt around `cal`.
    pub fn new(cal: &Cal, future_months: i32, unlimited_history: bool) -> BudgetDb {
        Self::new_with_today(cal, future_months, unlimited_history, Cal::today().get())
    }

    /// Explicit household-local date; works in runtimes without a system clock.
    pub fn new_with_today(cal: &Cal, future_months: i32, unlimited_history: bool, today: i32) -> BudgetDb {
        let mut db = BudgetDb {
            adjustments: Payment::new(today),
            version: "1".into(),
            today,
            ..Default::default()
        };
        db.rebuild_db(cal, future_months, unlimited_history);
        db
    }

    /// `BudgetDB.load`: parse, build, then clean up name collisions.
    pub fn from_loaded(l: bgt::Loaded, cal: &Cal, future_months: i32, unlimited_history: bool) -> BudgetDb {
        Self::from_loaded_with_today(l, cal, future_months, unlimited_history, Cal::today().get())
    }

    pub fn from_loaded_with_today(l: bgt::Loaded, cal: &Cal, future_months: i32, unlimited_history: bool, today: i32) -> BudgetDb {
        let mut db = Self::unplaced(l, today);
        db.rebuild_db(cal, future_months, unlimited_history);
        db
    }

    /// The file boundary must reject an unsafe expansion *before* allocating the day array
    /// or walking long loans. An error leaves the open document and source file intact.
    pub fn try_from_loaded_with_today(l: bgt::Loaded, cal: &Cal, future_months: i32, unlimited_history: bool, today: i32) -> Result<BudgetDb, String> {
        let mut db = Self::unplaced(l, today);
        for p in &db.payments {
            if !crate::date::is_calendar_date(p.start_date)
                || (p.end_mode() == END_MODE_DATE && !crate::date::is_calendar_date(p.end_date)) {
                return Err("A payment has an invalid start or end date. Check the dates or open a complete backup.".into());
            }
        }
        db.try_rebuild_db(cal, future_months, unlimited_history)?;
        Ok(db)
    }

    fn unplaced(l: bgt::Loaded, today: i32) -> BudgetDb {
        let mut db = BudgetDb {
            payments: l.payments,
            adjustments: l.adjustments.unwrap_or_else(|| Payment::new(today)),
            notes: l.notes,
            version: l.version,
            today,
            ..Default::default()
        };
        // Resolve the same legacy description/category collisions without a full
        // scan for every entry. After this pass no description can be a category.
        let descriptions: HashSet<_> = db.payments.iter().map(|p| p.description.clone()).collect();
        for p in &mut db.payments {
            if let Some(category) = &mut p.category {
                while category == crate::stats::UNACCOUNTED || descriptions.contains(category) {
                    category.push('-');
                }
            }
        }
        db
    }

    pub fn load(path: &Path, password: Option<&str>, cal: &Cal, future_months: i32, unlimited_history: bool) -> Result<BudgetDb, String> {
        let today = Cal::today().get();
        let l = bgt::load_file(path, today, password).map_err(|l| l.log)?;
        let mut db = BudgetDb::try_from_loaded_with_today(l, cal, future_months, unlimited_history, today)?;
        db.file_name = Some(path.display().to_string());
        Ok(db)
    }

    pub fn to_text(&self, password: Option<&str>) -> Result<String, String> {
        bgt::save_str(&self.payments, &self.adjustments, &self.notes, password)
    }

    pub fn save(&self, path: &Path, password: Option<&str>) -> Result<(), String> {
        bgt::save_file(path, &self.to_text(password)?)
    }

    // ---------- window ----------

    pub(crate) fn cal_index(&self, c: &Cal) -> Option<usize> {
        let v = c.get();
        if v < self.start_date_int || v > self.end_date_int { return None; }
        Some((self.y_offset[(c.year() - self.start_year) as usize] + c.day_of_year() - 1) as usize)
    }
    pub(crate) fn cal_index_int(&self, v: i32) -> Option<usize> { self.cal_index(&Cal::from_int(v)) }

    /// Whether the window can show month `c` truthfully. A month it holds but whose balances lean on
    /// history outside the window is not available: it must be rebuilt around, not shown from zero.
    pub fn is_month_available(&self, c: &Cal) -> bool {
        self.complete_from().ym() <= c.ym() && c.ym() <= self.end_date.ym()
    }

    /// The first month of the window that does not depend on what lies before it. Balances start from
    /// zero at the window start, so with history before the window every day up to the first checkpoint
    /// inside it is built from nothing, and that checkpoint would book the whole balance as a correction.
    /// (A loan can stretch the window back past that checkpoint, so this may be many months in.)
    fn complete_from(&self) -> Cal {
        let first = self.start_date_int;
        let before = self.adjustments.opt.iter().any(|a| norm(a.date) < first)
            || self.payments.iter().any(|p| placed_start(p) < first || p.opt.iter().any(|o| !o.deleted && norm(o.date) < first));
        let checkpoint = self.adjustments.opt.iter().map(|a| norm(a.date)).filter(|d| *d >= first).min();
        match checkpoint {
            Some(date) if before => {
                let mut month = Cal::from_int(date);
                month.set_day_one();
                month.add(Field::Month, 1);
                month
            }
            _ => self.start_date,
        }
    }

    /// `rebuildDB(cal, futureMonths, unlimitedHistory)`.
    pub fn rebuild_db(&mut self, cal: &Cal, future_months: i32, unlimited_history: bool) {
        let (start, end) = self.window(cal, future_months, unlimited_history);
        self.place_window(start, end);
    }

    /// Count recurrence work, not just input bytes. Fixed-count, dated and loan
    /// schedules walk beyond the visible window. A recent balance checkpoint can
    /// make that window tiny even when the original schedule is enormous.
    pub(crate) fn checked_window(&self, cal: &Cal, months: i32, unlimited: bool) -> Result<(Cal, Cal), String> {
        const TOO_LARGE: &str = "This budget needs too many calendar calculations. Check the dates, repeats and loan amounts, or choose a shorter range.";
        let mut until = *cal;
        until.add(Field::Month, months);
        let mut through = Cal::from_int(until.year().min(crate::date::YEAR_MAX) * 10000 + 1231);
        through.add(Field::Day, 2);
        let mut slots = 0u64;
        let mut scans = 0u64;
        for p in &self.payments {
            let start = Cal::from_int(p.start_date);
            let options = p.opt.len() as u64;
            let count = match p.end_mode() {
                END_MODE_DATE | END_MODE_INDEFINITE => {
                    let last = if p.end_mode() == END_MODE_DATE { Cal::from_int(p.end_date) } else { through };
                    let span = match p.freq_type {
                        'd' => Cal::diff(&start, &last),
                        'w' => Cal::diff(&start, &last) / 7,
                        'y' => last.year() - start.year(),
                        _ => (last.year() - start.year()) * 12 + last.month() - start.month(),
                    };
                    let frequency = if p.freq_type == 'W' { 1 } else { p.frequency.max(1) };
                    (span.max(0) / frequency) as u64 + 1
                }
                END_MODE_LOAN_PAID => {
                    let custom: f64 = p.opt.iter().filter(|o| !o.deleted).map(|o| o.amount).sum();
                    let outstanding = p.loan_amount.abs() - if p.amount < 0.0 { -custom } else { custom };
                    let payments = (outstanding.max(0.0) / p.amount.abs()).ceil();
                    if !outstanding.is_finite() || !payments.is_finite() || payments > 4_000_000.0 {
                        return Err(TOO_LARGE.into());
                    }
                    // A weekend shift can move up to three instalments onto the same date.
                    payments as u64 + 3 * options + 1
                }
                _ => p.n_pays.max(1) as u64,
            };
            slots = slots.saturating_add(count + options);
            if p.is_sticky() || p.is_tentative() || p.end_mode() == END_MODE_LOAN_PAID {
                scans = scans.saturating_add(count.saturating_mul(options + p.flag.len() as u64));
            }
            scans = scans.saturating_add(options.saturating_mul(options));
            if slots > 4_000_000 || scans > 128_000_000 { return Err(TOO_LARGE.into()); }
        }
        Ok(self.window(cal, months, unlimited))
    }

    /// An explicit jump may span the full supported calendar. Keep the tighter
    /// history limit for files and requests that choose the range themselves.
    pub fn navigate_to_month(&mut self, cal: &Cal, months: i32, unlimited: bool) -> Result<(), String> {
        if !crate::date::is_calendar_date(cal.get()) { return Err("Choose a valid month between years 1000 and 9999.".into()); }
        let (start, end) = self.checked_window(cal, months, unlimited)?;
        self.place_window(start, end);
        Ok(())
    }

    pub fn try_rebuild_db(&mut self, cal: &Cal, months: i32, unlimited: bool) -> Result<(), String> {
        let (start, end) = self.checked_window(cal, months, unlimited)?;
        if Cal::diff(&start, &end) >= 366_000 {
            return Err("That calendar range spans more than 1,000 years. Check the earliest payment and balance dates.".into());
        }
        self.place_window(start, end);
        Ok(())
    }

    pub(crate) fn place_window(&mut self, start: Cal, end: Cal) {
        self.start_date = start;
        self.end_date = end;
        self.start_year = start.year();
        let n_years = (end.year() - self.start_year + 1).max(1) as usize;
        self.y_offset = Vec::with_capacity(n_years);
        let mut y = start;
        let mut total = 0;
        for _ in 0..n_years {
            self.y_offset.push(total);
            total += y.max_day_of_year();
            y.add(Field::Year, 1);
        }
        self.days = (0..total).map(|_| BudgetDay::default()).collect();
        self.start_date_int = start.get();
        self.end_date_int = end.get();
        for i in 0..self.payments.len() {
            self.payments[i].calendar_days.clear();
            self.update_payment_inner(i, false);
        }
        self.update_adjustments(None);
    }

    /// The first and last day of the window `rebuild_db(cal, …)` builds: from the month of the
    /// latest balance checkpoint two months before `cal` (else of the earliest transaction), or
    /// every year with unlimited history, widened to cover a loan running across the start;
    /// through December of the year `future_months` after `cal`.
    pub fn window(&self, cal: &Cal, future_months: i32, unlimited_history: bool) -> (Cal, Cal) {
        let mut base = *cal;
        base.add(Field::Month, -2);
        let b = base.get();
        let mut latest_before = 0;
        let mut earliest = b;
        for a in &self.adjustments.opt {
            let date = norm(a.date);
            if date < b && latest_before < date { latest_before = date; }
            if earliest > date { earliest = date; }
        }
        if latest_before == 0 {
            latest_before = b;
            for p in &self.payments {
                latest_before = latest_before.min(placed_start(p));
                for o in &p.opt { if !o.deleted { latest_before = latest_before.min(norm(o.date)); } }
            }
        }
        if unlimited_history {
            for p in &self.payments {
                earliest = earliest.min(placed_start(p));
                for o in &p.opt { if !o.deleted { earliest = earliest.min(norm(o.date)); } }
            }
        }
        let mut start = Cal::from_int(if unlimited_history { earliest } else { latest_before });
        if unlimited_history { start.set(Field::Month, 0); start.set(Field::Day, 1); }
        for i in 0..self.payments.len() {
            if self.payments[i].end_mode() != END_MODE_LOAN_PAID { continue; }
            let ls = self.calc_loan_schedule(i, None);
            if start.gt(&ls.actual_start) && start.lt(&ls.actual_end) { start.set_cal(&ls.actual_start); }
        }
        start.set(Field::Day, 1);
        let mut end = *cal;
        end.add(Field::Month, future_months);
        end.set(Field::Month, 11);
        let last = end.max_day();
        end.set(Field::Day, last);
        // Viewing the last years must not build days past the calendar (a deliberate deviation).
        let date_max = Cal::from_int(crate::date::DATE_MAX);
        if end.gt(&date_max) { end = date_max; }
        // A month past the last year leaves nothing to build: the window never starts after it ends.
        if start.gt(&end) { start = end; start.set(Field::Day, 1); }
        (start, end)
    }

    /// `setLeftLimit`: start of the window becomes 1 January of its year (no rebuild).
    pub fn set_left_limit(&mut self) {
        self.start_date.set(Field::Month, 0);
        self.start_date.set(Field::Day, 1);
        self.start_date_int = self.start_date.get();
    }

    // ---------- day access ----------

    pub(crate) fn day_add(&mut self, day: usize, pmt: usize, amount: f64, suffix: char) {
        let d = &mut self.days[day];
        d.remove(pmt);
        d.transactions.push(Transaction { pmt, amount, balance: 0.0, suffix });
        d.sorted = false;
        self.payments[pmt].calendar_days.push(day);
    }
    pub(crate) fn day_add_regular(&mut self, day: usize, pmt: usize, amount: f64, suffix: char) {
        self.day_add(day, pmt, amount, suffix);
        self.days[day].regulars.push(pmt);
    }
    /// Place one scheduled slot. When this payment's regular transaction from the same scheduling
    /// run already sits on the day (daily business-days payments move Saturday and Sunday onto the
    /// Monday, or Friday with early pay), the amounts are added instead of the later slot replacing
    /// the earlier one, so placement agrees with the loan schedule and the planned statistics.
    pub(crate) fn day_place_regular(&mut self, day: usize, pmt: usize, amount: f64, suffix: char) {
        if self.days[day].regulars.contains(&pmt) {
            if let Some(t) = self.days[day].get_mut(pmt) {
                t.amount = snap_to_cent(t.amount + amount);
                if suffix == SUFFIX_LAST || t.suffix == SUFFIX_LAST { t.suffix = SUFFIX_LAST; } else { t.suffix = SUFFIX_ADJUSTED; }
                self.days[day].regulars.push(pmt);
                self.days[day].sorted = false;
                return;
            }
        }
        self.day_add_regular(day, pmt, amount, suffix);
    }
    pub(crate) fn day_add_restorable(&mut self, day: usize, pmt: usize) {
        let d = &mut self.days[day];
        if !d.restorable.contains(&pmt) {
            d.restorable.push(pmt);
            self.payments[pmt].calendar_days.push(day);
        }
    }
    pub(crate) fn day_mut(&mut self, day: usize) -> &mut BudgetDay { &mut self.days[day] }

    /// `getDay(cal)`: `None` outside the window; balances are brought up to date first.
    pub fn get_day(&mut self, c: &Cal) -> Option<&BudgetDay> {
        let i = self.cal_index(c)?;
        if !self.in_sync { self.calc_balances(None); }
        let payments = &self.payments;
        sort_transactions(&mut self.days[i], |p| payments[p].disabled);
        Some(&self.days[i])
    }

    pub fn n_days(&self) -> usize { self.days.len() }

    /// `calcBalances(from)`.
    pub fn calc_balances(&mut self, from: Option<&Cal>) {
        if self.in_sync { return; }
        self.in_sync = true;
        let mut start = 0;
        let mut running = 0.0;
        if let Some(f) = from {
            if f.in_range(&self.start_date, &self.end_date) {
                if let Some(i) = self.cal_index(f) {
                    if i > 0 { start = i; running = self.days[i - 1].closing_balance; }
                }
            }
        }
        let disabled: Vec<bool> = self.payments.iter().map(|p| p.disabled).collect();
        for day in &mut self.days[start..] {
            sort_transactions(day, |p| disabled[p]);
            day.opening_balance = running;
            for t in day.transactions.iter_mut() {
                // Cent amounts: a day that nets to nothing must leave the balance where it was, to the cent.
                if !disabled[t.pmt] { running = snap_to_cent(running + t.amount); }
                t.balance = running;
            }
            if day.closing_balance_adjusted {
                let diff = day.closing_balance - running;
                // A checkpoint typed equal to the balance shown leaves ~1e-12 of float residue: not an adjustment.
                day.adjustment_diff = if diff.abs() < 0.005 { 0.0 } else { diff };
                running = day.closing_balance;
            } else {
                day.closing_balance = running;
                day.adjustment_diff = 0.0;
            }
        }
    }

    // ---------- adjustments ----------

    fn update_adjustments(&mut self, cal: Option<&Cal>) {
        self.update_count += 1;
        for d in &mut self.days { d.closing_balance_adjusted = false; }
        for k in 0..self.adjustments.opt.len() {
            let o = self.adjustments.opt[k].clone();
            if let Some(i) = self.cal_index_int(o.date) {
                self.days[i].closing_balance_adjusted = true;
                self.days[i].closing_balance = o.amount;
            }
        }
        if self.in_sync {
            self.in_sync = false;
            if cal.is_some() { self.calc_balances(cal); }
        }
    }
    pub fn update_adjustment(&mut self, cal: &Cal, amount: f64) {
        self.adjustments.set_custom_amount(cal.get(), amount);
        self.update_adjustments(Some(cal));
    }
    pub fn remove_adjustment(&mut self, cal: &Cal) {
        self.adjustments.clear(cal.get());
        self.update_adjustments(Some(cal));
    }
    pub fn adjustments_size(&self) -> usize { self.adjustments.opt.len() }
    pub fn get_adjustment(&self, i: usize) -> &PaymentOption { &self.adjustments.opt[i] }
    pub fn latest_adjustment_date(&self) -> i32 {
        self.adjustments.opt.iter().filter(|o| o.date / 10000 != 9999).map(|o| o.date).max().unwrap_or(-1)
    }
    /// The checkpoint that opens the budget: the earliest one, when no enabled payment has anything
    /// before it. It says what the household started with, so it is neither income nor a correction.
    /// Read from the stored dates, so the answer does not depend on the loaded window.
    pub fn starting_balance_date(&self) -> Option<i32> {
        let first = self.adjustments.opt.iter().filter(|o| o.date / 10000 != 9999).map(|o| norm(o.date)).min()?;
        let earlier = self.payments.iter().filter(|p| !p.disabled)
            .any(|p| placed_start(p) < first || p.opt.iter().any(|o| !o.deleted && norm(o.date) < first));
        (!earlier).then_some(first)
    }
    /// The first and last dates that hold anything: payments, dated changes and checkpoints.
    pub fn data_span(&self) -> Option<(i32, i32)> {
        let dated = self.adjustments.opt.iter().map(|o| norm(o.date))
            .chain(self.payments.iter().flat_map(|p| {
                let end = (p.end_mode() == END_MODE_DATE).then(|| norm(p.end_date));
                [placed_start(p)].into_iter().chain(end).chain(p.opt.iter().filter(|o| !o.deleted).map(|o| norm(o.date)))
            }))
            .filter(|d| d / 10000 != 9999);
        dated.fold(None, |span, d| Some(span.map_or((d, d), |(lo, hi): (i32, i32)| (lo.min(d), hi.max(d)))))
    }
    pub fn oldest_adjustment_date(&self) -> i32 {
        let mut m = self.today;
        for o in &self.adjustments.opt { m = m.min(o.date); }
        for p in &self.payments { for o in &p.opt { m = m.min(o.date); } }
        m
    }
    pub fn day_note(&self, cal: &Cal) -> Option<String> { self.adjustments.get_note(cal.get()) }
    pub fn set_day_note(&mut self, cal: &Cal, text: Option<&str>) { self.adjustments.set_note(cal.get(), text) }

    // ---------- collection ----------

    pub fn size(&self) -> usize { self.payments.len() }
    pub fn get(&self, i: usize) -> &Payment { &self.payments[i] }
    pub fn get_by_id(&self, id: i32) -> Option<usize> { self.payments.iter().position(|p| p.id == id) }

    /// `add(p)`: assigns `max id + 1`, appends, schedules; returns the index.
    pub fn add(&mut self, mut p: Payment) -> usize {
        p.id = self.next_payment_id.max(self.payments.iter().map(|q| q.id).max().unwrap_or(0) + 1).max(1);
        self.next_payment_id = p.id + 1;
        p.calendar_days.clear();
        self.payments.push(p);
        let i = self.payments.len() - 1;
        self.update_payment(i);
        i
    }

    /// `update(p)`: re-schedule one payment after it changed.
    pub fn update_payment(&mut self, i: usize) { self.update_payment_inner(i, true); }

    /// Puts `payment` (an edited copy of payment `i`, possibly taken before a rebuild) in place of
    /// payment `i` and re-schedules it. The engine keeps its own record of the days `i` occupies:
    /// a copy's record may point at days of an earlier window.
    pub fn replace_payment(&mut self, i: usize, mut payment: Payment) {
        payment.calendar_days = std::mem::take(&mut self.payments[i].calendar_days);
        self.payments[i] = payment;
        self.update_payment(i);
    }

    pub(crate) fn remove_from_budget_days(&mut self, i: usize) {
        let days = std::mem::take(&mut self.payments[i].calendar_days);
        for d in days {
            let day = &mut self.days[d];
            day.remove(i);
            day.regulars.retain(|&p| p != i);
            day.restorable.retain(|&p| p != i);
        }
        self.update_count += 1;
        self.in_sync = false;
    }

    pub fn delete_payment(&mut self, i: usize) {
        self.payments.remove(i);
        self.relayout();
    }

    /// `sort()`: description (case-insensitive), then start date, then end date.
    pub fn sort(&mut self) {
        self.payments.sort_by(|a, b| {
            fold_key(&a.description).cmp(&fold_key(&b.description))
                .then(a.start_date.cmp(&b.start_date))
                .then(a.end_date.cmp(&b.end_date))
        });
        self.relayout();
    }

    /// Re-place every payment from scratch (after reordering or deleting payments).
    fn relayout(&mut self) {
        for d in &mut self.days { *d = BudgetDay::default(); }
        for i in 0..self.payments.len() {
            self.payments[i].calendar_days.clear();
            self.update_payment_inner(i, false);
        }
        self.update_adjustments(None);
        self.in_sync = false;
    }

    pub fn is_valid_category(&self, cat: Option<&str>, except: Option<usize>) -> bool {
        let Some(cat) = cat else { return true };
        if cat == crate::stats::UNACCOUNTED { return false; }
        !self.payments.iter().enumerate().any(|(i, p)| Some(i) != except && p.description == cat)
    }
    pub fn is_valid_description(&self, desc: &str, except: Option<usize>) -> bool {
        !self.payments.iter().enumerate().any(|(i, p)| Some(i) != except && p.category.as_deref() == Some(desc))
    }
    pub fn categories(&self) -> Vec<String> {
        let mut v: Vec<String> = self.payments.iter().filter_map(|p| p.category.clone()).collect();
        v.sort_by_key(|s| fold_key(s));
        // The sort is stable, so the first spelling in payment order of each folded name is kept.
        v.dedup_by(|a, b| fold_key(a) == fold_key(b));
        v
    }
    pub fn most_changed_payment(&self) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, p) in self.payments.iter().enumerate() {
            if best.is_none_or(|(_, n)| p.opt.len() > n) { best = Some((i, p.opt.len())); }
        }
        best.map(|(i, _)| i)
    }
    /// Distinct deleted-option dates (one per date) of every payment with exactly this description.
    pub fn all_deleted_options(&self, desc: &str, from: i32, to: i32) -> Vec<PaymentOption> {
        let mut v: Vec<PaymentOption> = Vec::new();
        for p in self.payments.iter().filter(|p| p.description == desc) {
            for o in p.deleted_in(from, to) {
                if !v.iter().any(|x| x.date == o.date) { v.push(o); }
            }
        }
        v.sort_by_key(|o| o.date);
        v
    }
}
