// The balance drawn as a water level, as in the Windows app (docs/ux.md, "Visual system"). The drawing is data:
// level across each day, moving only where one day meets the next, never past the balances on either side, and on
// a scale that always includes zero. It uses SVG attributes only, because the page's policy allows no inline styles.
const EASE = 0.2;
// The highest and lowest the water stands, as on Windows, so both ends of the scale stay visible.
const TOP = 8;
const FLOOR = 92;
const round = (value) => Math.round(value * 100) / 100;

/** Turns a balance into a height from 0 (top) to 100 (bottom) for the given days. */
export function levelOf(balances) {
  const high = Math.max(0, ...balances),
    low = Math.min(0, ...balances);
  // With nothing in the account on any day there is no scale: the water lies on the floor.
  if (high === low) return () => FLOOR;
  return (balance) => round(TOP + ((high - balance) / (high - low)) * (FLOOR - TOP));
}

/** The surface of the water, one unit of width a day. */
export function crestPath(levels) {
  let path = `M0 ${levels[0]}`;
  levels.forEach((level, day) => {
    const next = levels[day + 1];
    if (next === undefined) path += `H${day + 1}`;
    else if (next !== level)
      path += `H${round(day + 1 - EASE)}C${day + 1} ${level} ${day + 1} ${next} ${round(day + 1 + EASE)} ${next}`;
  });
  return path;
}

const closed = (crest) => `${crest}V101H0Z`;
const spans = (days, test) =>
  days.map((day, i) => (test(day) ? `<rect x="${i}" y="0" width="1" height="101"/>` : '')).join('');

/** The panel's water: deep up to today and paler ahead, red where the balance is below zero, a lamp on today. */
export function tidePanel(days, now, lowDate) {
  const level = levelOf(days.map((d) => d.closingBalance)),
    levels = days.map((d) => level(d.closingBalance)),
    crest = crestPath(levels),
    at = (date) => days.findIndex((d) => d.date === date),
    percent = (index) => `${round(((index + 0.5) / days.length) * 100)}%`,
    today = at(now),
    low = at(lowDate),
    below = days.some((d) => d.closingBalance < 0);
  const mark = (name, index, r) =>
    index < 0 ? '' : `<circle class="${name}" cx="${percent(index)}" cy="${levels[index]}%" r="${r}"/>`;
  return `<svg class="tide" aria-hidden="true" width="100%" height="100%"><defs><clipPath id="tide-past"><rect x="0" y="0" width="${today + 1}" height="101"/></clipPath>${below ? `<clipPath id="tide-below">${spans(days, (d) => d.closingBalance < 0)}</clipPath>` : ''}</defs>
 <svg viewBox="0 0 ${days.length} 100" preserveAspectRatio="none" width="100%" height="100%"><g class="tide-water"><path class="ahead" d="${closed(crest)}"/><path class="past" clip-path="url(#tide-past)" d="${closed(crest)}"/>${below ? `<path class="below" clip-path="url(#tide-below)" d="${closed(crest)}"/>` : ''}<path class="crest" vector-effect="non-scaling-stroke" d="${crest}"/></g></svg>
 ${below ? `<line class="zero" x1="0" x2="100%" y1="${level(0)}%" y2="${level(0)}%"/>` : ''}${low === today ? '' : mark('low-mark', low, 4)}${mark('lamp', today, 7)}</svg>`;
}

/** The same water behind the calendar, cut into its weeks. `offset` is the weekday of the first day. */
export function tideWeeks(days, offset) {
  const level = levelOf(days.map((d) => d.closingBalance)),
    path = closed(crestPath(days.map((d) => level(d.closingBalance)))),
    weeks = Math.ceil((offset + days.length) / 7);
  return Array.from(
    { length: weeks },
    (_, week) =>
      `<svg class="week week-${week + 1}" aria-hidden="true" viewBox="0 0 7 100" preserveAspectRatio="none"><path transform="translate(${offset - week * 7} 0)" d="${path}"/></svg>`
  ).join('');
}

/** Still water with the lamp on it: the sign-in screen, before there is a budget. */
export const calmWater = () =>
  '<svg class="tide" aria-hidden="true" width="100%" height="100%"><rect class="past" x="0" y="58%" width="100%" height="42%"/><line class="crest" x1="0" x2="100%" y1="58%" y2="58%"/><circle class="lamp" cx="78%" cy="58%" r="8"/></svg>';
