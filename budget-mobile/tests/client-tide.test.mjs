// The water on Today and behind the calendar is the balance itself, so it must never show a level no day has.
import test from 'node:test';
import assert from 'node:assert/strict';
import { calmWater, crestPath, levelOf, tidePanel, tideWeeks } from '../public/tide.mjs';

const days = (...balances) => balances.map((closingBalance, i) => ({ date: 20261201 + i, closingBalance }));

test('zero is always on the scale, and more money is higher water', () => {
  const rich = levelOf([900, 1000]);
  assert.equal(rich(0), 92, 'a month far above zero still stands on zero');
  assert.ok(rich(1000) < rich(900) && rich(900) < rich(0));
  const poor = levelOf([-300, -100]);
  assert.equal(poor(-300), 92);
  assert.ok(poor(0) < poor(-100), 'zero is above water that is below zero');
  assert.equal(levelOf([0, 0])(0), 92, 'an empty account is water on the floor, not a full tank');
  assert.equal(levelOf([])(0), 92);
});

test('each day is level, and the change lies between two days without passing either', () => {
  assert.equal(crestPath([50, 50, 50]), 'M0 50H3', 'days alike are one flat line');
  const path = crestPath([20, 80]);
  assert.equal(path, 'M0 20H0.8C1 20 1 80 1.2 80H2');
  const heights = [...path.matchAll(/C([\d. ]+)H/g)].flatMap(([, c]) => c.trim().split(/ /).filter((_, i) => i % 2).map(Number));
  assert.ok(heights.every((y) => y >= 20 && y <= 80), 'the curve stays between its two days');
});

test('the calendar cuts one drawing into its weeks', () => {
  const month = days(...Array.from({ length: 31 }, (_, i) => 100 * i)),
    weeks = tideWeeks(month, 2).split('</svg>').slice(0, -1);
  assert.equal(weeks.length, 5);
  assert.deepEqual(weeks.map((w) => w.match(/translate\((-?\d+) 0\)/)[1]), ['2', '-5', '-12', '-19', '-26']);
  assert.equal(new Set(weeks.map((w) => w.match(/ d="([^"]+)"/)[1])).size, 1, 'every week shows the same water');
  assert.equal(tideWeeks(days(...Array(31).fill(1)), 6).split('</svg>').length - 1, 6, 'a month over six weeks');
});

test('trouble is drawn only when a day is below zero', () => {
  const fine = tidePanel(days(10, 20, 30), 20261202, 20261201),
    short = tidePanel(days(10, -20, 30), 20261201, 20261202);
  assert.ok(!/below|zero/.test(fine));
  assert.match(short, /class="zero"/);
  assert.equal(short.match(/<clipPath id="tide-below">(.*?)<\/clipPath>/)[1], '<rect x="1" y="0" width="1" height="101"/>');
  assert.match(fine, /class="lamp" cx="50%"/, 'the lamp stands on today');
  assert.match(fine, /class="low-mark" cx="16.67%"/);
  assert.ok(!/low-mark/.test(tidePanel(days(10, 20), 20261201, 20261201)), 'today is not marked twice');
});

test('the drawing needs no inline style, which the page policy refuses', () => {
  for (const svg of [tidePanel(days(1, -2), 20261201, 20261202), tideWeeks(days(1, -2), 0), calmWater()]) {
    assert.ok(!/style=/.test(svg));
    assert.ok(/^<svg[^>]* aria-hidden="true"/.test(svg), 'screen readers get the figures as text instead');
  }
});
