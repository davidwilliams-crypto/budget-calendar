import { dateInput, dateNumber, offsetDate } from './engine.mjs';
// Disabling controls preserves their values while excluding them from FormData.
// A single date accepts only amount, note and status; series settings must remain
// unavailable until the user deliberately chooses a series scope, and a date's
// status stays out of series edits. A one-time entry has no scope to choose: its
// status and its other details are edited together.
export function lastWeekdayLabel(value) {
  return `Last ${new Intl.DateTimeFormat('en-CA', { weekday: 'long', timeZone: 'UTC' }).format(new Date(`${value}T12:00:00Z`))} of the month`;
}
export const isOneTime = (payment) => (payment.flags & 240) === 48 && payment.n_pays === 1;
// An amount as people type it: "1,250.50" and "12,50" (a phone's decimal comma) are understood, and
// anything else that is not plainly an amount is refused instead of being guessed at.
export function parseMoney(text, { typed = true, negative = false } = {}) {
  const value = String(text ?? '')
    .trim()
    .replace(/^\$\s*/, '')
    .replace(/^\u2212/, '-');
  const plain = /^-?\d+,\d{1,2}$/.test(value)
    ? value.replace(',', '.')
    : /^-?\d{1,3}(,\d{3})+(\.\d*)?$/.test(value)
      ? value.replace(/,/g, '')
      : value;
  if (!/^-?(\d+\.?\d*|\.\d+)$/.test(plain)) throw Error('Enter an amount in numbers, such as 1250.50.');
  if (typed && /\.\d{3,}$/.test(plain)) throw Error('Use whole cents, such as 12.50.');
  const amount = Number(plain);
  if (!negative && amount < 0) throw Error('Enter the amount without a minus sign, and choose Expense or Income.');
  if (Math.abs(amount) > 1000000000000) throw Error('That amount is too large.');
  return amount;
}
// Cents are always shown in full. An older amount with a fraction of a cent is shown exactly, so saving leaves it alone.
export const moneyInput = (amount) =>
  Math.round(amount * 100) / 100 === amount ? amount.toFixed(2) : String(amount);
// Every field, also those the chosen scope leaves out: a change made under another scope is still a draft.
export const formValues = (form, names) =>
  JSON.stringify(
    Array.from(form.elements)
      .filter((field) => field.name && (!names || names.includes(field.name)))
      .map((field) => [field.name, field.type === 'checkbox' ? field.checked : field.value])
  );
export function bindEditorScope(form) {
  const scope = form.elements.namedItem('scope'),
    date = form.elements.namedItem('date'),
    period = form.elements.namedItem('freq_type'),
    every = form.elements.namedItem('frequency'),
    flag = form.elements.namedItem('flag');
  const seriesFields = [
    'description',
    'category',
    'date',
    'repeat',
    'frequency',
    'freq_type',
    'end_mode',
    'end_date',
    'n_pays',
    'loan_amount',
    'grace_period_days',
    'disabled',
    'bit-1',
    'bit-2',
    'bit-4',
    'bit-8',
    'bit-256'
  ];
  const repeat = form.elements.namedItem('repeat'),
    endMode = form.elements.namedItem('end_mode'),
    schedule = form.querySelector('[data-recurrence]');
  const update = () => {
    const occurrence = scope?.value === 'one',
      recurring = repeat.value === 'repeat';
    for (const name of seriesFields) form.elements.namedItem(name).disabled = occurrence;
    for (const section of form.querySelectorAll('[data-series-fields]')) section.hidden = occurrence;
    if (flag) {
      flag.disabled = Boolean(scope) && !occurrence;
      form.querySelector('[data-occurrence-fields]').hidden = flag.disabled;
    }
    schedule.hidden = !recurring;
    schedule.disabled = !recurring || occurrence;
    for (const [name, mode] of [
      ['end_date', '32'],
      ['n_pays', '48'],
      ['loan_amount', '64']
    ]) {
      const field = form.elements.namedItem(name),
        inactive = endMode.value !== mode;
      field.disabled = occurrence || !recurring || inactive;
      field.closest('label').hidden = inactive;
    }
    const label = lastWeekdayLabel(
      date.value && date.value !== date.defaultValue ? date.value : form.dataset.start
    );
    period.querySelector('option[value=L]').textContent = label;
    const ignored = period.value === 'W';
    every.closest('label').hidden = ignored;
    every.disabled = occurrence || ignored;
    form.querySelector('[data-repeat-hint]').textContent =
      period.value === 'L'
        ? `The first date moves to the last ${label.split(' ')[1]} of its month.`
        : ignored
          ? 'Keeps the same week of the month, such as the second Tuesday.'
          : '';
    const hint = form.querySelector('[data-scope-hint]');
    if (hint)
      hint.textContent = occurrence
        ? 'Amount, paid status and note apply to this date.'
        : scope.value === 'future'
          ? 'Earlier dates keep their schedule.'
          : 'Changes apply to past and future dates.';
  };
  for (const field of [scope, repeat, period, date, endMode]) field?.addEventListener('change', update);
  update();
}
// An untouched amount box means the series amount stays, whatever this one date shows. Typing in it, even the same figure, sets it.
export function seriesAmount(entered, shown, original, typed = false) {
  if (original === undefined || typed || Math.abs(entered) !== Math.abs(shown)) return entered;
  return Math.sign(entered) === Math.sign(shown) ? original : -original;
}
export function paymentCommand(data, { id, original = {}, shown, date, typed, single }) {
  const record = id != null,
    entered =
      parseMoney(data.get('amount'), { typed: Boolean(typed) }) * (data.get('kind') === 'expense' ? -1 : 1),
    when = dateNumber(data.get('date') || dateInput(date)),
    scope = data.get('scope'),
    note = data.get('note').trim(),
    once = data.get('repeat') === 'once',
    mode = once ? 48 : Number(data.get('end_mode')),
    period = data.get('freq_type') ?? original.freq_type ?? 'm',
    typedEvery = data.get('frequency');
  let flags = (original.flags || 0) & ~(240 | 1 | 2 | 4 | 8 | 256);
  for (const bit of [1, 2, 4, 8, 256]) if (data.has(`bit-${bit}`)) flags |= bit;
  flags |= mode;
  const payment = {
    ...original,
    amount: seriesAmount(entered, shown, original.amount, typed),
    description: data.get('description').trim(),
    start_date: record && when === date ? original.start_date : when,
    frequency:
      typedEvery === null ? (original.freq_type === period ? original.frequency : 1) : Number(typedEvery),
    freq_type: period,
    flags,
    n_pays: once ? 1 : Number(data.get('n_pays') ?? original.n_pays ?? 1),
    end_date: dateNumber(data.get('end_date') || dateInput(original.end_date || when)),
    category: data.get('category').trim() || null,
    loan_amount:
      mode === 64 && data.get('loan_amount')
        ? parseMoney(data.get('loan_amount'), {
            typed: data.get('loan_amount') !== moneyInput(original.loan_amount || 0)
          })
        : (original.loan_amount ?? 0),
    grace_period_days: Number(data.get('grace_period_days') ?? original.grace_period_days ?? 0),
    disabled: data.has('disabled'),
    flag_value: original.flag_value || '^'
  };
  const moved = record && when !== date,
    elsewhere = (list) => (list || []).filter((item) => item.date !== when && item.date !== date),
    here = (list) => (list || []).find((item) => item.date === date && !item.deleted);
  if (note) payment.note = [...elsewhere(original.note), { date: when, note }];
  else if (record) payment.note = elsewhere(original.note);
  if (record) {
    const own = here(original.opt),
      carried = original.flags & 256 && shown !== original.amount && (typed || entered !== shown);
    if (once && !isOneTime(original)) {
      // One time means the date that is open, not the first date the series ever had.
      Object.assign(payment, { start_date: when, amount: entered, opt: [] });
    } else if (single && moved) {
      // The entry is the figure on screen. Its earlier date must not stay behind as a second one.
      Object.assign(payment, { amount: entered, opt: [] });
    } else if (own || carried) {
      // This date's own amount goes with it. Left alone it would hide the figure just typed, or stay
      // on the old date and count the payment twice.
      payment.opt = [...elsewhere(original.opt), { date: when, amount: entered, deleted: false }];
    } else if (moved) payment.opt = elsewhere(original.opt);
    if (moved)
      for (const name of ['flag', 'hilighting']) {
        const item = here(original[name]);
        payment[name] = [...elsewhere(original[name]), ...(item ? [{ ...item, date: when }] : [])];
      }
    if (scope == null && data.has('flag')) {
      const value = data.get('flag');
      payment.flag = [
        ...elsewhere(original.flag),
        ...(value === payment.flag_value ? [] : [{ date: when, value }])
      ];
    }
  }
  const command = { type: 'put_payment', payment };
  if (record) {
    command.id = id;
    if (scope === 'future') command.from = date;
  }
  return command;
}
// A date can shift off a weekend or to the month's last weekday. What belongs to that date (its note, status,
// colour and own amount) goes to the date that really shows, or it would not be seen again.
// `datesOf` lists the dates the engine gives a trial save.
export function settleDates(command, date, when, datesOf) {
  const { payment } = command,
    moved = when !== date || command.id == null,
    dated = ['opt', 'note', 'flag', 'hilighting'].filter((name) =>
      payment[name]?.some((item) => item.date === when && !item.deleted)
    );
  if (!dated.length || (!moved && dated.includes('opt'))) return command;
  const dates = datesOf({
    ...command,
    payment: { ...payment, ...(payment.opt && { opt: payment.opt.filter((item) => item.date !== when) }) }
  });
  if (!dates.length || dates.includes(when)) return command;
  const days = (a, b) => Math.abs(Date.parse(dateInput(a)) - Date.parse(dateInput(b))),
    actual = dates.reduce((best, d) => (days(d, when) < days(best, when) ? d : best));
  for (const name of dated)
    payment[name] = payment[name]
      .filter((item) => item.date !== actual)
      .map((item) => (item.date === when ? { ...item, date: actual } : item));
  return command;
}
// Whether an edit can change which dates a payment has, or which of them count.
export function changesSchedule(original, payment) {
  const mode = payment.flags & 240,
    differs = (name) => (original[name] ?? null) !== (payment[name] ?? null);
  return (
    ['start_date', 'freq_type', 'frequency'].some(differs) ||
    Boolean(original.disabled) !== Boolean(payment.disabled) ||
    ((original.flags ^ payment.flags) & (240 | 1 | 2 | 4)) !== 0 ||
    (mode === 32 && differs('end_date')) ||
    (mode === 48 && differs('n_pays')) ||
    (mode === 64 && differs('loan_amount'))
  );
}
// One forecast reaches ten years, so an older series is read in spans.
export function paymentDates(snapshot, ids, from, to, engine, today) {
  const dates = [];
  for (let start = from; start <= to; start = offsetDate(start, 3651))
    dates.push(
      ...engine({
        action: 'forecast',
        snapshot,
        today,
        from: start,
        to: Math.min(offsetDate(start, 3650), to)
      }).days.flatMap((d) => d.transactions.filter((t) => ids.includes(t.id)).map(() => d.date))
    );
  return dates;
}
// Plain text for a real date move, from the dates before and after a trial save; null when no date moves.
export function dateMovePreview({ scope, before, after, when, date, label, switched }) {
  if (switched && scope === 'all') {
    const past = before.filter((d) => d < date);
    if (past.length)
      return `${past.length === 1 ? '1 earlier payment' : `${past.length} earlier payments`} (${label(past[0])}${past.length > 1 ? ` to ${label(past.at(-1))}` : ''}) ${switched === 'off' ? `also ${past.length === 1 ? 'stops' : 'stop'} counting` : `${past.length === 1 ? 'counts' : 'count'} again`}, so past balances will change. Choose “This date and later” to leave them alone.`;
  }
  const previous = new Set(before),
    nextDates = new Set(after);
  const changed = before.some((d) => !nextDates.has(d)) || after.some((d) => !previous.has(d));
  if (!changed) return null;
  const pivot = Math.min(date, when),
    next = (list) =>
      list
        .filter((d) => d >= pivot)
        .slice(0, 3)
        .map((d) => label(d))
        .join(', ') || 'none',
    later = (list) => list.filter((d) => d >= pivot).length,
    moved =
      next(after) !== next(before)
        ? `Next dates become ${next(after)} (were ${next(before)}).`
        : `The next two years have ${later(after)} payment${later(after) === 1 ? '' : 's'} (was ${later(before)}).`;
  if (scope === 'future') return `${moved} Earlier dates stay as they are.`;
  const earlier = before.filter((d) => d < pivot && !nextDates.has(d)),
    span =
      earlier.length > 1
        ? `${label(earlier[0])} to ${label(earlier.at(-1))}`
        : earlier.length
          ? label(earlier[0])
          : '';
  return `${moved} ${earlier.length > 1 ? `${earlier.length} earlier payments (${span}) come off the schedule, and past months will change.` : earlier.length ? `1 earlier payment (${span}) comes off the schedule, and past months will change.` : 'This changes every date, past and future.'}`;
}
// Null means the figure is unchanged, so nothing is saved. Blank never removes a balance.
export function balanceCommand(date, text, existing) {
  const typed = String(text ?? '').trim();
  if (!typed) throw Error('Enter a balance. To take one off, use Remove this balance.');
  const amount = parseMoney(typed, { negative: true, typed: typed !== String(existing) });
  return amount === existing ? null : { type: 'balance', date, amount };
}
