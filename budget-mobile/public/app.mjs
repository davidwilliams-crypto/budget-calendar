import { calmWater, levelOf, tidePanel, tideWeeks } from './tide.mjs';
import {
  api as request,
  checkedAccount,
  checkedBudgets,
  ApiError,
  OfflineError,
  isOffline,
  isUnavailable
} from './api.mjs';
import { makeBackup, readBackup } from './backup.mjs';
import {
  bindEditorScope,
  paymentCommand,
  dateMovePreview,
  paymentDates,
  balanceCommand,
  lastWeekdayLabel,
  parseMoney,
  moneyInput,
  formValues,
  settleDates,
  changesSchedule,
  isOneTime
} from './editor-scope.mjs';
import { claimWriterLock } from './writer-lock.mjs';
import { openStorage } from './storage.mjs';
import { SyncState, upcomingEntries, undoStatus, undoMessages, compareSnapshots } from './state.mjs';
import { syncStatus, updateAllowed } from './status.mjs';
import { loadEngine, householdToday, dateInput, dateNumber, offsetDate } from './engine.mjs';
import {
  generateRecoveryKey,
  importRecoveryKey,
  sealSnapshot,
  openSnapshot,
  assertSyncSnapshot
} from './crypto.mjs';

const root = document.querySelector('#app'),
  sheet = document.querySelector('#sheet'),
  updateBar = document.querySelector('#update-bar');
let db,
  engine,
  user,
  budget,
  state,
  key,
  passcodeSet = null, // null until the service has said whether there is one
  page = 'today',
  authMode = 'login',
  authError = '',
  syncError = '',
  syncBusy = null,
  syncAsked = false,
  syncFailures = 0,
  syncRetryAt = 0,
  syncWaiting = false, // a conflict is waiting for the open form to close
  selectedDate,
  history = [],
  members = [],
  invites = [],
  budgets = [],
  unpaidOpen = false,
  leftBehind = [], // saved work for households this account can no longer open
  signInNeeded = false,
  installPrompt,
  contextEpoch = 0,
  transitioning = false,
  lastRenderedToday = null,
  lastSync,
  lastStoredSync,
  updateWorker = null,
  updateAccepted = false,
  updateActivated = false,
  updateCheckedAt = 0,
  checkForUpdate = () => {},
  actionsRunning = 0;
const api = (path, body, method) => request(path, body, method, user?.id);
const esc = (value) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]
  );
// The narrow symbol shows "$", as Windows does, where a phone set to English (US) would show "CA$" on every figure.
const currency = new Intl.NumberFormat(undefined, {
  style: 'currency',
  currency: 'CAD',
  currencyDisplay: 'narrowSymbol'
});
const money = (value) => currency.format(value ?? 0);
// Formatters are built once and reused: a calendar page used to build one for every day.
const dateFormats = new Map();
const dateLabel = (n, opts = { month: 'short', day: 'numeric' }) => {
  const id = JSON.stringify(opts);
  let format = dateFormats.get(id);
  if (!format) {
    format = new Intl.DateTimeFormat(undefined, opts);
    dateFormats.set(id, format);
  }
  return format.format(new Date(`${dateInput(n)}T12:00:00`));
};
const today = () =>
  householdToday(state?.value.working.timeZone || Intl.DateTimeFormat().resolvedOptions().timeZone);
const activeContext = (epoch, accountId) => epoch === contextEpoch && user?.id === accountId;
function captureDocument() {
  const epoch = contextEpoch,
    accountId = user.id,
    id = budget.id,
    localState = state,
    localKey = key,
    localToday = today();
  return {
    state: localState,
    key: localKey,
    id,
    accountId,
    today: localToday,
    current: () =>
      activeContext(epoch, accountId) && state === localState && key === localKey && budget?.id === id
  };
}
const transitionScreen = () => {
  root.innerHTML =
    '<main class="loading"><h1>Opening your household…</h1><p>Your saved work stays with its original household.</p></main>';
};
function clearHousehold() {
  state = null;
  budget = null;
  key = null;
  passcodeSet = null;
  history = [];
  members = [];
  invites = [];
  agendaLimit = 12;
  lastStoredSync = lastSync = null;
  selectedDate = null;
  syncError = '';
  signInNeeded = false;
  const notice = document.querySelector('#notice');
  notice.classList.remove('visible');
  notice.replaceChildren();
}
function checkedSnapshot(snapshot, id) {
  assertSyncSnapshot(snapshot, id);
  engine({ action: 'validate', snapshot });
  householdToday(snapshot.timeZone);
  return snapshot;
}
async function readRemote(remote, localKey, id) {
  if (remote?.id !== id || !Number.isSafeInteger(remote.revision) || remote.revision < 1)
    throw Error('Invalid household response. Your local work is unchanged.');
  return checkedSnapshot(await openSnapshot(remote.payload, localKey, id, remote.revision), id);
}
const button = (text, action, classes = 'secondary', extra = '') =>
  `<button class="${classes}" data-action="${action}" ${extra}>${text}</button>`;
function notify(text, undoId) {
  // An open dialog covers the page, so a message under it would never be seen.
  if (sheet.open) {
    let message = sheet.querySelector('.sheet-message');
    if (!message) {
      message = document.createElement('p');
      message.className = 'sheet-message';
      message.setAttribute('role', 'status');
      sheet.querySelector('.sheet-top').after(message);
    }
    message.textContent = text;
    return;
  }
  const n = document.querySelector('#notice');
  n.textContent = text;
  n.classList.toggle('with-undo', Boolean(undoId));
  if (undoId) {
    const undo = document.createElement('button');
    undo.type = 'button';
    undo.className = 'notice-undo';
    undo.dataset.action = 'undo';
    undo.dataset.id = undoId;
    undo.textContent = 'Undo';
    n.append(undo);
  }
  n.classList.add('visible');
  clearTimeout(notify.timer);
  notify.timer = setTimeout(() => n.classList.remove('visible'), undoId ? 8000 : 6500);
}
// The message is about what was just tapped. Only synchronize reports that syncing failed.
function fail(error) {
  const text = error.message || String(error);
  if (!state && !(error instanceof OfflineError)) syncError = text;
  notify(text);
  render();
}
let dialogTrigger = null,
  actionTrigger = null,
  agendaLimit = 12;
function guardDraft(form) {
  // Store the initial field values in this dialog only. Changing a field
  // back to its original value should not force a discard confirmation.
  const current = () => formValues(form);
  let original, editing, scroll;
  queueMicrotask(() => {
    if (form.isConnected) original = current();
  });
  const dirty = () => original !== undefined && current() !== original;
  const close = sheet.querySelector('.sheet-close'),
    title = sheet.querySelector('h2'),
    heading = title.textContent;
  const review = document.createElement('div');
  review.className = 'stack';
  review.hidden = true;
  review.innerHTML =
    '<p class="lead">Your changes to this form haven’t been saved.</p><button type="button" class="primary wide">Keep editing</button><button type="button" class="secondary danger wide">Discard draft</button>';
  const [keep, discard] = review.querySelectorAll('button');
  form.after(review);
  function resume() {
    review.hidden = true;
    form.hidden = false;
    title.textContent = heading;
    sheet.scrollTop = scroll;
    (editing || title).focus({ preventScroll: true });
  }
  keep.onclick = resume;
  discard.onclick = () => sheet.close();
  form.addEventListener('focusin', (e) => {
    editing = e.target;
  });
  function cancel() {
    if (!review.hidden) {
      resume();
      return;
    }
    if (form.querySelector('[type=submit]')?.disabled) return;
    if (!dirty()) {
      sheet.close();
      return;
    }
    scroll = sheet.scrollTop;
    form.hidden = true;
    review.hidden = false;
    title.textContent = 'Discard unsaved changes?';
    sheet.scrollTop = 0;
    keep.focus();
  }
  close.onclick = cancel;
  sheet.oncancel = (event) => {
    event.preventDefault();
    cancel();
  };
  sheet.dirtyDraft = dirty;
}

function modal(title, content, submit) {
  // A dialog that opens after a wait finds its button disabled and the focus already gone.
  if (!sheet.open)
    dialogTrigger = root.contains(document.activeElement) ? document.activeElement : actionTrigger;
  sheet.innerHTML = `<div class="sheet-top"><h2 id="dialog-title" tabindex="-1">${esc(title)}</h2><button class="sheet-close" aria-label="Close dialog" type="button">×</button></div>${content}`;
  sheet.setAttribute('aria-labelledby', 'dialog-title');
  sheet.oncancel = null;
  sheet.dirtyDraft = null;
  sheet.querySelector('.sheet-close').onclick = () => sheet.close();
  const form = sheet.querySelector('form');
  if (form?.hasAttribute('data-draft')) guardDraft(form);
  if (form && submit)
    form.onsubmit = async (event) => {
      event.preventDefault();
      const action = form.querySelector('[type=submit]');
      if (action.disabled || !sheet.open || !form.isConnected) return;
      action.disabled = true;
      const error = form.querySelector('.form-error');
      if (error) error.textContent = '';
      try {
        await submit(new FormData(form), form);
      } catch (e) {
        if (!form.isConnected || !sheet.open) return;
        if (error) {
          error.textContent = e.message;
          error.scrollIntoView({ block: 'nearest' });
        } else notify(e.message);
      } finally {
        action.disabled = false;
      }
    };
  if (!sheet.open) sheet.showModal();
  sheet.scrollTop = 0;
  sheet.querySelector('h2').focus({ preventScroll: true });
  showUpdate();
}
function footer(label = 'Save on this device') {
  return `<p class="form-error" role="alert"></p><div class="form-footer"><button type="submit" class="primary wide">${label}</button></div>`;
}
// A forecast sends the whole budget through the engine. Results are kept per budget contents (a new object after
// every change), so tapping another day or drawing the same page again does not calculate the same month twice.
const forecasts = new WeakMap();
function forecast(from = today(), to = offsetDate(from, 30)) {
  const working = state.value.working,
    now = today(),
    id = `${now}:${from}:${to}`;
  let known = forecasts.get(working);
  if (!known) {
    known = new Map();
    forecasts.set(working, known);
  }
  if (!known.has(id))
    known.set(id, engine({ action: 'forecast', snapshot: working, today: now, from, to }));
  return known.get(id);
}
function statusMarkup() {
  const v = state?.value,
    { status, kind, detail } = syncStatus({
      conflict: Boolean(v?.conflict),
      pending: v?.pending.length || 0,
      offline: isOffline(),
      syncError,
      checking: syncAsked,
      lastSync: lastSync || Date.parse(v?.updatedAt),
      updatedAt: v?.updatedAt
    });
  return `<div class="status ${kind}" role="status" title="${esc(detail)}"><strong>${esc(status)}</strong><span>${esc(detail)}</span></div>`;
}
function refreshStatus() {
  const shown = document.querySelector('.status'),
    next = statusMarkup();
  if (shown && shown.outerHTML !== next) shown.outerHTML = next;
}
function canUpdate() {
  return updateAllowed({
    sheetOpen: sheet.open,
    signInForm: Boolean(root.querySelector('#auth-form')),
    pending: state?.value.pending.length || 0,
    conflict: Boolean(state?.value.conflict),
    busy: transitioning || actionsRunning > 0
  });
}
function showUpdate() {
  updateBar.hidden =
    !(updateActivated || (updateWorker?.state === 'installed' && !updateAccepted)) || !canUpdate();
}
function applyUpdate() {
  if (!canUpdate()) {
    showUpdate();
    return;
  }
  if (updateActivated) {
    location.reload();
    return;
  }
  if (updateWorker?.state === 'installed') {
    updateAccepted = true;
    updateBar.hidden = true;
    updateWorker.postMessage({ type: 'skip-waiting' });
  }
}
updateBar.querySelector('button').onclick = applyUpdate;
// Only the person starts an update, and only from a quiet moment. Anything else keeps running the build it opened with.
function watchWorker(registration) {
  const found = (worker) => {
    updateWorker = worker;
    updateAccepted = false;
    showUpdate();
  };
  if (registration.waiting && navigator.serviceWorker.controller) found(registration.waiting);
  registration.addEventListener('updatefound', () => {
    const worker = registration.installing;
    worker?.addEventListener('statechange', () => {
      if (worker.state === 'installed' && navigator.serviceWorker.controller) found(worker);
    });
  });
  navigator.serviceWorker.addEventListener('controllerchange', () => {
    if (!updateAccepted) return;
    updateActivated = true;
    updateWorker = null;
    if (canUpdate()) location.reload();
    else showUpdate();
  });
  checkForUpdate = () => {
    if (navigator.onLine && Date.now() - updateCheckedAt > 1800000) {
      updateCheckedAt = Date.now();
      registration.update().catch(() => {});
    }
  };
}
function authView() {
  root.innerHTML = `<main class="auth-shell"><div class="tide-card auth-hero"><div class="auth-title"><img src="./icon-192.png" width="44" height="44" alt=""><h1>Budget Calendar</h1></div><p>See what is left in the account on every day, together with your household.</p><div class="tide-box">${calmWater()}</div></div><div class="tabs" role="tablist" aria-label="Account action">${[
    ['login', 'Sign in'],
    ['join', 'Join household'],
    ['setup', 'First setup']
  ]
    .map(([mode, label]) =>
      button(
        label,
        `auth-${mode}`,
        mode === authMode ? 'active' : '',
        'role="tab" aria-controls="auth-form" tabindex="' +
          (mode === authMode ? 0 : -1) +
          '" aria-selected="' +
          (mode === authMode) +
          '"'
      )
    )
    .join(
      ''
    )}</div><form id="auth-form">${authMode === 'setup' ? '<label>Server setup token<input name="setupToken" required autocomplete="off" type="password"><small>Supplied by the person hosting your private service.</small></label>' : ''}${authMode === 'join' ? '<label>Invitation code<input name="code" required autocomplete="off" autocapitalize="none" autocorrect="off" spellcheck="false"><small>Use the private code shared by your household owner.</small></label>' : ''}<label>Username<input name="username" required autocomplete="username" maxlength="128" placeholder="you@example.com" autocapitalize="none" autocorrect="off" spellcheck="false"></label><label>Password<input name="password" type="password" required minlength="12" maxlength="256" autocomplete="${authMode === 'login' ? 'current-password' : 'new-password'}">${authMode === 'login' ? '' : '<small>At least 12 characters.</small>'}</label><p class="form-error" role="alert">${esc(authError)}</p><button class="primary wide" type="submit">${authMode === 'login' ? 'Sign in' : authMode === 'join' ? 'Create account & join' : 'Create owner account'}</button></form><p class="help">${authMode === 'join' ? 'Already have an account? Sign in, then accept the invitation in Settings.' : 'Each household member uses their own account.'} Budget contents are encrypted on your device. Unlock new devices with your household passcode.</p></main>`;
  const form = document.querySelector('#auth-form');
  form.onsubmit = signIn;
  form.setAttribute('aria-label', root.querySelector('[role=tab][aria-selected=true]').textContent);
  showUpdate();
}
async function signIn(event) {
  event.preventDefault();
  const form = event.currentTarget,
    submit = form.querySelector('[type=submit]');
  if (submit.disabled) return;
  const data = Object.fromEntries(new FormData(form));
  data.username = data.username.trim();
  if (data.code) data.code = data.code.trim();
  if (data.setupToken) data.setupToken = data.setupToken.trim();
  const error = form.querySelector('.form-error');
  error.textContent = '';
  submit.disabled = true;
  const tabs = root.querySelectorAll('[role="tab"]');
  tabs.forEach((tab) => (tab.disabled = true));
  try {
    const result = await api(authMode === 'join' ? '/invites/accept' : `/${authMode}`, data);
    const account = checkedAccount(result.user, data.username);
    await db.put('last-user', account);
    clearHousehold();
    budgets = [];
    page = 'today';
    user = account;
    authError = '';
    if (result.budgetId) await db.put(`selection:${user.id}`, result.budgetId);
    await loadHousehold();
  } catch (e) {
    if (!form.isConnected) {
      fail(e);
      return;
    }
    error.textContent = e.message;
    form.elements.namedItem('password').select();
  } finally {
    submit.disabled = false;
    tabs.forEach((tab) => (tab.disabled = false));
  }
}
function emptyHousehold() {
  if (budgets.length) {
    root.innerHTML = `<main class="auth-shell"><h1>Open a household</h1><p class="lead">Signed in as ${esc(user.username)}. Choose a household to open with its passcode or recovery key.</p>
   ${syncError ? `<p class="error-box" role="alert">${esc(syncError)}</p>` : ''}
   <div class="stack">${button('Unlock household', 'unlock', 'primary wide')}${button('Sign in again', 'reauth', 'quiet-button')}${button('Sign out', 'logout', 'quiet-button')}</div>${leftBehindMarkup()}</main>`;
    return;
  }
  root.innerHTML = `<main class="auth-shell"><div class="topbar"><img src="./icon-192.png" class="brand-mark" alt=""><div class="brand"><strong>${esc(user.username)}</strong></div></div><h1>Start your household budget</h1><p class="lead">Create a private budget, or accept the invitation someone shared with you.</p>${isOffline() ? '<div class="warning-box" role="status">You are offline. Reconnect to open or create a household.</div>' : syncError ? `<div class="error-box">${esc(syncError)}</div>` : ''}<div class="panel stack">${button('Create household budget', 'create', 'primary wide')}${button('Accept invitation', 'join', 'secondary wide')}${button('Sign in again', 'reauth', 'quiet-button')} ${button('Sign out', 'logout', 'quiet-button')}</div>${leftBehindMarkup()}<p class="help">Creating a budget chooses a household passcode you can remember. Share it privately with members after inviting them; the recovery key stays the emergency backup.</p></main>`;
}
const navPaths = {
  today: 'M2 18c2.5 0 2.5-2.4 5-2.4s2.5 2.4 5 2.4 2.5-2.4 5-2.4 2.5 2.4 5 2.4 M12 4.5a3 3 0 1 0 0 6 3 3 0 1 0 0-6',
  calendar:
    'M7 3v4m10-4v4M3 10h18M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2M8 14h1m3 0h1m3 0h1m-9 3h1m3 0h1',
  activity: 'M3 6v5h5 M3 11a9 9 0 1 1 2 7 M12 7v5l3 2',
  settings:
    'M4 6h6m4 0h6M4 18h3m4 0h9M4 12h10m4 0h2M10 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0M14 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0M7 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0'
};
function navigation() {
  return ['today', 'calendar', 'activity', 'settings']
    .map(
      (
        id
      ) => `<button data-action="${id}" class="nav-item ${page === id ? 'active' : ''}" ${page === id ? 'aria-current="page"' : ''}>
  <span class="nav-icon" aria-hidden="true"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="${navPaths[id]}"/></svg></span>
  ${id[0].toUpperCase() + id.slice(1)}</button>`
    )
    .join('');
}
function replacementFor(element) {
  if (!element) return null;
  if (element.id) return document.getElementById(element.id);
  if (!element.dataset.action) return null;
  return Array.from(root.querySelectorAll('[data-action]')).find(
    (candidate) =>
      ['action', 'id', 'date', 'revision'].every(
        (name) => candidate.dataset[name] === element.dataset[name]
      ) && candidate.getAttribute('aria-label') === element.getAttribute('aria-label')
  );
}
function render() {
  if (!writerLease || transitioning) return;
  if (!user) {
    authView();
    return;
  }
  if (!state || !budget) {
    emptyHousehold();
    showUpdate();
    return;
  }
  const previous = root.contains(document.activeElement) ? document.activeElement : null;
  if (root.dataset.page !== page) {
    root.dataset.page = page;
    root.scrollTop = 0;
    window.scrollTo(0, 0);
  }
  lastRenderedToday = today();
  let content;
  try {
    content =
      page === 'today'
        ? todayView()
        : page === 'calendar'
          ? calendarView()
          : page === 'activity'
            ? activityView()
            : settingsView();
  } catch (e) {
    content = `<div class="error-box" role="alert">${esc(e.message)}</div>${page === 'calendar' ? button('Jump to today', 'calendar-now') : ''}`;
  }
  root.innerHTML = `<div class="app-shell"><header class="topbar household-bar"><img src="./icon-192.png" class="brand-mark" alt=""><div class="brand"><strong>${esc(state.value.working.name)}</strong></div>${statusMarkup()}<button class="avatar" data-action="settings" aria-label="Open settings">${esc(user.username.slice(0, 1).toUpperCase())}</button></header>${state.value.conflict ? conflictView() : ''}${syncError && !isOffline() ? `<div class="error-box" role="alert">${esc(syncError)} ${signInNeeded ? button('Sign in again', 'reauth', 'secondary') : button('Retry', 'sync', 'quiet-button')}</div>` : ''}<main>${content}</main><nav class="bottom-nav" aria-label="Main navigation">${navigation()}</nav></div>`;
  bindPage();
  showUpdate();
  if (previous) replacementFor(previous)?.focus({ preventScroll: true });
}
function entryMarkup(transaction, date) {
  const { amount, description, category, flag, disabled, id } = transaction;
  const detail = [
    category && `<span>${esc(category)}</span>`,
    flag === ';' && '<span class="tag paid">Paid</span>',
    flag === '#' && '<span class="tag important">Important</span>',
    disabled && '<span class="tag">Off</span>'
  ]
    .filter(Boolean)
    .join(' ');
  return `<li><button class="entry${disabled ? ' off' : amount > 0 ? ' money-in' : ''}" data-action="entry" data-id="${esc(id)}" data-date="${date}">
   <span class="entry-main"><span class="entry-title">${esc(description)}</span>${detail ? `<span class="entry-sub">${detail}</span>` : ''}</span>
   <span class="entry-amount ${amount > 0 ? 'income' : ''}">${amount > 0 ? '+' : ''}${esc(money(amount))}</span>
 </button></li>`;
}
const addButton = () => button('Add entry', 'add', 'primary inline-add');
function upcomingList(upcoming, now, days) {
  const groups = new Map();
  for (const { date, t } of upcoming.slice(0, agendaLimit)) {
    if (!groups.has(date)) groups.set(date, []);
    groups.get(date).push(t);
  }
  return Array.from(groups, ([date, entries]) => {
    const name = date === now ? 'Today' : date === offsetDate(now, 1) ? 'Tomorrow' : '',
      left = days.find((d) => d.date === date)?.closingBalance;
    return `<div class="agenda-head${date === now ? ' now' : ''}"><h3 class="agenda-date">${name ? `<strong>${name}</strong> ` : ''}${esc(dateLabel(date, { weekday: 'short', month: 'short', day: 'numeric' }))}</h3><span class="agenda-left${left < 0 ? ' trouble' : ''}">${esc(money(left))} left</span></div>
   <ul class="entry-list">${entries.map((t) => entryMarkup(t, date)).join('')}</ul>`;
  }).join('');
}
// Bills from the last month nobody has marked paid. Shown once the household marks entries paid at all.
function unpaidEntries(now) {
  const marks = state.value.working.payments.some(
    ({ payment: p }) => p.flag_value === ';' || p.flag?.some((f) => f.value === ';')
  );
  return marks
    ? forecast(offsetDate(now, -31), offsetDate(now, -1)).days.flatMap((d) =>
        d.transactions
          .filter((t) => !t.disabled && t.flag !== ';' && t.amount < 0)
          .map((t) => ({ t, date: d.date }))
      )
    : [];
}
function unpaidPanel(now) {
  const list = unpaidEntries(now);
  if (!list.length) return '';
  return `<details class="unpaid" ${unpaidOpen ? 'open' : ''}><summary>Not marked paid in the last 31 days <span class="badge">${list.length}</span></summary><ul class="entry-list">${list
    .map(
      ({ t, date }) =>
        `<li class="unpaid-row"><button class="entry" data-action="entry" data-id="${esc(t.id)}" data-date="${date}"><span class="entry-main"><span class="entry-title">${esc(t.description)}</span><span class="entry-sub">${esc(dateLabel(date, { weekday: 'short', month: 'short', day: 'numeric' }))}</span></span><span class="entry-amount">${esc(money(t.amount))}</span></button>${button('Paid', 'paid', 'secondary', `data-id="${esc(t.id)}" data-date="${date}" aria-label="Mark ${esc(t.description)} on ${esc(dateLabel(date))} paid"`)}</li>`
    )
    .join('')}</ul></details>`;
}
// The days drawn on Today, for reading the balance under a finger. The water rises once, when the app opens; the
// first sync often draws the page again meanwhile, so the new drawing carries on from where the old one was.
const RISE = 1300;
let tide = null,
  tideShown;
const sinceTide = () => performance.now() - (tideShown ??= performance.now());
function todayView() {
  const now = today(),
    data = forecast(),
    current = data.days.find((d) => d.date === now),
    upcoming = upcomingEntries(data),
    low = data.lowPoint,
    steady = data.days.every((d) => d.closingBalance === current?.closingBalance),
    lastSet = (state.value.working.adjustments?.opt || [])
      .filter((o) => !o.deleted && o.date <= now)
      .reduce((latest, o) => Math.max(latest, o.date), 0);
  // A week behind and the month ahead, so the water shows where the balance came from as well as where it goes.
  tide = { now, days: forecast(offsetDate(now, -7), offsetDate(now, 30)).days };
  const rise = sinceTide() < RISE ? ' rise' : '';
  return `<div class="page-heading compact-heading"><h1>Today</h1><p>${esc(dateLabel(now, { weekday: 'long', month: 'long', day: 'numeric' }))}</p></div>
 <div class="dashboard-grid"><section class="overview" aria-label="Forecast overview">
  <div class="tide-card"><h2 id="tide-label">Closing balance today</h2><div class="balance-amount" id="tide-amount">${esc(money(current?.closingBalance))}</div>
  <div class="tide-box${rise}" id="tide">${tidePanel(tide.days, now, low?.date)}</div>
  ${low ? `<button class="tide-low" data-action="forecast-day" data-date="${low.date}"><span>${steady ? 'No change in the next 31 days' : low.date === now ? 'Today is the lowest of the next 31 days' : `Lowest in the next 31 days, ${esc(dateLabel(low.date))}`}</span><strong class="${low.balance < 0 ? 'trouble' : ''}">${esc(money(low.balance))} <span aria-hidden="true">›</span></strong></button>` : ''}</div>
  ${
   lastSet
     ? button(
         `<span>Balance last set ${lastSet === now ? 'today' : esc(dateLabel(lastSet))}</span><strong>Update</strong>`,
         'balance-today',
         'secondary wide starting-balance last-set'
       )
     : button('Set today’s balance', 'balance-today', 'secondary wide starting-balance')
 }
  <div class="metrics"><div class="metric"><span>Money in, next 31 days</span><strong class="income">${esc(money(data.totals.moneyIn))}</strong></div>
  <div class="metric"><span>Money out, next 31 days</span><strong>${esc(money(data.totals.moneyOut))}</strong></div></div></section>
 <section><div class="section-heading"><h2>Coming up</h2>${addButton()}</div>
 ${unpaidPanel(now)}
 ${upcoming.length ? upcomingList(upcoming, now, data.days) : '<div class="empty">No entries planned in the next 31 days.</div>'}
 ${upcoming.length > agendaLimit ? button(`Show more (${upcoming.length - agendaLimit} remaining)`, 'more-entries', 'secondary wide') : ''}
 ${button('Open the calendar', 'calendar', 'quiet-button')}</section></div>
 <p class="help">Forecasts use your budget entries and household time zone (${esc(state.value.working.timeZone)}). Check your bank for your actual balance.</p>`;
}
function calendarView() {
  const now = today(),
    selected = selectedDate || now,
    first = Number(String(selected).slice(0, 6) + '01');
  const start = new Date(`${dateInput(first)}T12:00:00Z`),
    end = new Date(start);
  end.setUTCMonth(end.getUTCMonth() + 1, 0);
  const last = dateNumber(end.toISOString().slice(0, 10)),
    data = forecast(first, last),
    day = data.days.find((d) => d.date === selected);
  const cells = data.days
    .map((d) => {
      const active = d.transactions.some((t) => !t.disabled),
        paid = d.transactions.some((t) => !t.disabled && t.amount > 0),
        label = dateLabel(d.date, { weekday: 'long', month: 'long', day: 'numeric' });
      return `<button class="day ${d.date === selected ? 'selected' : ''} ${d.date === now ? 'today' : ''} ${d.closingBalance < 0 ? 'negative' : ''}" data-action="day" data-date="${d.date}" tabindex="${d.date === selected ? 0 : -1}" ${d.date === now ? 'aria-current="date"' : ''} aria-pressed="${d.date === selected}" aria-label="${d.date % 100} ${esc(money(d.closingBalance))} closing balance${d.closingBalance < 0 ? ', below zero' : ''}, ${esc(label)}${active ? ', entries planned' : ''}${d.adjusted ? ', balance set' : ''}">
   <span class="day-number">${d.date % 100}</span> <small>${esc(money(d.closingBalance))}</small>
   <span class="day-marks" aria-hidden="true">${active ? `<i class="dot${paid ? ' money-in' : ''}"></i>` : ''}${d.adjusted ? '<i class="balance-mark"></i>' : ''}</span></button>`;
    })
    .join('');
  return `<div class="calendar-heading"><h1 class="calendar-title">Calendar</h1>${button('Jump to today', 'calendar-now', 'quiet-button')}</div><div class="calendar-toolbar">
  <input id="month-picker" type="month" min="1000-01" max="9999-12" value="${dateInput(first).slice(0, 7)}" aria-label="Choose month">
  <div class="month-actions">${button('‹', 'month-step', 'secondary', `aria-label="Previous month" data-date="${offsetDate(first, -1)}" ${first <= 10000101 ? 'disabled' : ''}`)}
  ${button('›', 'month-step', 'secondary', `aria-label="Next month" data-date="${offsetDate(last, 1)}" ${last >= 99991231 ? 'disabled' : ''}`)}</div></div>
 <div class="month-grid" role="group" aria-label="Calendar days. Use arrow keys to move by day or week.">${['Su', 'Mo', 'Tu', 'We', 'Th', 'Fr', 'Sa'].map((n) => `<span class="weekday">${n}</span>`).join('')}${tideWeeks(data.days, start.getUTCDay())}${'<span></span>'.repeat(start.getUTCDay())}${cells}</div>
 <section aria-labelledby="selected-day"><div class="selected-summary"><div><h2 id="selected-day" tabindex="-1">${esc(dateLabel(selected, { weekday: 'long', month: 'short', day: 'numeric' }))}</h2>
 <span>Closing balance</span><strong class="${day?.closingBalance < 0 ? 'trouble' : ''}">${esc(money(day?.closingBalance))}</strong></div>
 ${button(day?.adjusted ? 'Change balance' : 'Set balance', 'balance', 'quiet-button')}</div>
 ${day?.adjusted ? `<p class="balance-set">◆ Balance set to ${esc(money(day.closingBalance))}. Later days build from this figure.</p>` : ''}
 ${day?.note ? `<p class="help">${esc(day.note)}</p>` : ''}
 <div class="section-heading"><h2>Day’s entries</h2>${addButton()}</div>
 ${day?.transactions.length ? `<ul class="entry-list">${day.transactions.map((t) => entryMarkup(t, selected)).join('')}</ul>` : '<div class="empty">No entries planned for this day.</div>'}
 ${button(day?.note ? 'Edit day note' : 'Add a day note', 'day-note', 'quiet-button')}</section>`;
}
const undoName = (record) => {
  const c = record.changes[0];
  return c.kind === 'payment'
    ? (c.before || c.after).description
    : `${c.kind === 'balance' ? 'Balance' : 'Day note'}, ${dateLabel(c.ref)}`;
};
function undoRow(record) {
  const status = undoStatus(state.value, record.id);
  return `<div class="activity-row"><div class="row"><strong>${esc(record.summary)}</strong>${status === 'ready' ? button('Undo', 'undo', 'quiet-button', `data-id="${esc(record.id)}"`) : ''}</div><small>${esc(undoName(record))}, ${esc(new Date(record.at).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }))}</small>${status === 'ready' ? '' : `<small>${esc(status === 'undone' ? 'Undone' : undoMessages[status])}</small>`}</div>`;
}
function undoPanel() {
  const list = state.value.undo;
  return list.length
    ? `<div class="panel"><h2>Your recent edits</h2><p>Made on this device. An undo is saved as a new change for the household.</p>${list.map(undoRow).join('')}</div>`
    : '';
}
function activityView() {
  return `<div class="page-heading"><div><h1>Activity</h1><p>Every change this household has shared.</p></div>${button('Refresh', 'refresh-activity', 'quiet-button')}</div>${undoPanel()}<div class="panel">${history.length ? history.map((h) => `<div class="activity-row"><div class="row"><strong>${esc(h.summary || 'Budget created')}</strong><span class="badge">v${esc(h.revision)}</span></div><small>${esc(h.author?.username || 'Household member')}, ${esc(new Date(h.createdAt).toLocaleString())}</small>${button('Review this snapshot', 'history-review', 'quiet-button', `data-revision="${esc(h.revision)}"`)}</div>`).join('') : '<p>No activity loaded yet. Reconnect and refresh to see shared changes.</p>'}</div>${state.value.pending.length ? `<div class="panel"><h2>Only on this device</h2><p>${state.value.pending.length} pending change(s). They are saved locally and will appear in shared activity after the service acknowledges them.</p>${syncError ? `<p>${esc(syncError)}</p>` : ''}${state.value.conflict ? '' : button('Discard unsent changes…', 'abandon', 'quiet-button danger')}</div>` : ''}`;
}
function settingsView() {
  return `<div class="page-heading"><div><h1>Settings</h1><p>Your account, the people in ${esc(state.value.working.name)} and your backups.</p></div></div><div class="panel"><h2>Account & connection</h2><p>Signed in as <strong>${esc(user.username)}</strong><br>${esc(location.origin)}<br>Role: ${esc(budget.role || 'member')}</p>${button('Sync now', 'sync', 'secondary')} ${button('Sign in again', 'reauth', 'quiet-button')} ${button('Change password', 'password', 'quiet-button')} ${button('Sign out', 'logout', 'quiet-button')}<p class="help">Pending changes remain on this device. Signing out does not clear your locally saved budget.</p>${budgets.length > 1 ? `<label>Open household<select id="budget-picker">${budgets.map((b) => `<option value="${esc(b.id)}" ${b.id === budget.id ? 'selected' : ''}>${esc(b.name)}</option>`).join('')}</select></label>` : ''}</div><div class="panel"><div class="row"><h2>Members</h2>${button('Refresh', 'refresh-members', 'quiet-button')}</div>${members.map((m) => `<div class="member"><span class="avatar member-avatar" aria-hidden="true">${esc(m.username.slice(0, 1).toUpperCase())}</span><div><strong>${esc(m.username)}</strong><small>${esc(m.role)}</small></div>${budget.role === 'owner' && m.role !== 'owner' ? button('Revoke', 'revoke', 'quiet-button danger', `data-id="${esc(m.id)}"`) : ''}</div>`).join('') || '<p class="help">Connect to see who shares this household.</p>'}${invites.length ? `<h3>Waiting invitations</h3>${invites.map((i) => `<div class="member"><div><strong>${esc(i.recipient)}</strong><small>Expires ${esc(new Date(i.expiresAt).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }))}</small></div>${button('Cancel', 'cancel-invite', 'quiet-button danger', `data-id="${esc(i.id)}" aria-label="Cancel the invitation for ${esc(i.recipient)}"`)}</div>`).join('')}` : ''}${budget.role === 'owner' ? button('Invite a household member', 'invite', 'secondary wide') : ''}${button('Accept an invitation', 'join', 'quiet-button')}</div>${leftBehindMarkup()}<div class="panel"><h2>Passcode, recovery & backups</h2><p>Members unlock this household on a new device with its passcode. Your account password cannot decrypt a budget; the recovery key is the emergency backup if the passcode is lost.</p><div class="stack">${passcodeSet === null ? '<p class="help">Connect to see or change the household passcode.</p>' : ''}${budget.role === 'owner' && passcodeSet !== null ? button(passcodeSet ? 'Change household passcode' : 'Set household passcode', 'passcode', 'secondary wide') : ''}${budget.role === 'owner' && passcodeSet ? button('Remove household passcode', 'passcode-remove', 'quiet-button danger') : ''}${passcodeSet ? button('Show recovery key', 'show-key', 'quiet-button') : ''}${button('Export encrypted backup', 'backup', 'secondary wide')}${button('Restore encrypted backup', 'restore', 'secondary wide')}${button('Export budget file (.bgt)', 'export-bgt', 'secondary wide')}${button('Create another household', 'create', 'quiet-button')}</div><p class="help">A backup includes one current local snapshot with pending edits reflected in it. The replay queue and server history are retained separately. Choose a password to protect a .bgt file. Keep the password with your recovery information.</p></div><div class="panel"><h2>On your home screen</h2><p>In Android Chrome, open the browser menu and choose “Add to Home screen” or “Install app”. Open this app once online to cache its calculation engine. ${installPrompt ? 'An install action is ready below.' : ''}</p>${installPrompt ? button('Install Budget Calendar', 'install', 'secondary wide') : ''}<p class="help">Browser storage can be cleared or evicted. A local save is not a shared backup; “Synced” means the service acknowledged your changes.</p></div>`;
}
function conflictView() {
  return `<section class="warning-box" role="alert"><h2>Two versions need your review.</h2><p>${state.value.conflict.rewound ? 'The service went back to an earlier version, as after restoring a backup. This phone still has the newer one.' : 'Your edits are safe on this device. Another device saved a newer revision.'} Review both before choosing what to keep.</p>${button('Review versions', 'review-conflict', 'secondary')}</section>`;
}
function chooseDay(date, scroll = false) {
  if (date < 10000101 || date > 99991231 || !Number.isInteger(date)) return;
  selectedDate = date;
  render();
  document.querySelector('.day.selected')?.focus({ preventScroll: !scroll });
}
// A finger drawn along the water reads the balance of each day; lifting it returns to today.
function bindTide() {
  const box = document.querySelector('#tide'),
    lamp = box?.querySelector('.lamp');
  if (!lamp) return;
  if (box.classList.contains('rise')) box.style.setProperty('--since', `${-sinceTide()}ms`);
  const { days, now } = tide,
    level = levelOf(days.map((d) => d.closingBalance)),
    show = (day) => {
      const name = dateLabel(day.date, { weekday: 'short', month: 'short', day: 'numeric' });
      document.querySelector('#tide-label').textContent =
        day.date === now ? 'Closing balance today' : `Closing balance ${name}`;
      document.querySelector('#tide-amount').textContent = money(day.closingBalance);
      lamp.setAttribute('cx', `${((days.indexOf(day) + 0.5) / days.length) * 100}%`);
      lamp.setAttribute('cy', `${level(day.closingBalance)}%`);
    },
    read = (event) => {
      const { left, width } = box.getBoundingClientRect(),
        index = Math.floor(((event.clientX - left) / width) * days.length);
      show(days[Math.min(days.length - 1, Math.max(0, index))]);
    },
    rest = () => show(days.find((d) => d.date === now));
  box.addEventListener('pointerdown', read);
  box.addEventListener('pointermove', (event) => {
    if (event.pointerType === 'mouse' || event.buttons) read(event);
  });
  for (const type of ['pointerup', 'pointercancel', 'pointerleave']) box.addEventListener(type, rest);
}
function bindPage() {
  document.querySelector('#month-picker')?.addEventListener('change', (event) => {
    const input = event.target;
    if (!input.value || !input.validity.valid || !/^\d{4}-\d{2}$/.test(input.value)) {
      input.value = dateInput(selectedDate || today()).slice(0, 7);
      notify('Choose a month between January 1000 and December 9999.');
      return;
    }
    selectedDate = dateNumber(input.value + '-01');
    render();
    document.querySelector('#month-picker')?.focus();
  });
  document.querySelector('.month-grid')?.addEventListener('keydown', (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey || !event.target.matches('[data-action=day]')) return;
    const date = Number(event.target.dataset.date),
      step = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[event.key];
    if (!step) return;
    event.preventDefault();
    chooseDay(offsetDate(date, step), true);
  });
  document.querySelector('#budget-picker')?.addEventListener('change', (event) => {
    const left = state.value.pending.length,
      { name } = state.value.working;
    if (state.value.conflict) {
      notify('Review the two versions before switching households.');
      event.target.value = budget.id;
      return;
    }
    openBudget(event.target.value)
      .then(() => {
        if (left)
          notify(
            `${left === 1 ? 'One change' : `${left} changes`} in ${name} ${left === 1 ? 'stays' : 'stay'} on this phone and will sync when you open it again.`
          );
      })
      .catch(fail);
  });
  bindTide();
  document.querySelector('.unpaid')?.addEventListener('toggle', (event) => {
    unpaidOpen = event.target.open;
  });
}

// A lost creation reply can be retried with the same id and encrypted key slot.
// Older servers accept the budget without the slot. Never overwrite a passcode
// another device has already set while this phone was offline.
async function finishCreation(request, current) {
  const { id, slot } = request;
  let result;
  try {
    result = await api(`/budgets/${id}`);
  } catch (error) {
    if (!current()) return;
    if (error.status !== 404) throw error;
    result = await api('/budgets', request);
  }
  if (!current()) return;
  const candidate = await db.get(`key:${user.id}:${id}`);
  if (!current()) return;
  if (!candidate) throw Error('The key for this new household is missing. Keep the recovery key you saved.');
  if (
    result?.role !== 'owner' ||
    (result.revision === 1 &&
      (result.payload?.data !== request.payload.data || result.payload?.iv !== request.payload.iv))
  ) {
    throw Error('The service did not confirm the saved household. Your pending copy was kept.');
  }
  await readRemote(result, candidate, id);
  if (!current()) return;
  if (slot && !result.passcodeSet) {
    try {
      await api(`/budgets/${id}/passcode`);
    } catch (e) {
      if (!current()) return;
      if (e.status !== 404) throw e;
      try {
        await api(`/budgets/${id}/passcode`, { slot, onlyIfAbsent: true }, 'PUT');
      } catch (error) {
        if (error.code !== 'passcode_exists') throw error;
      }
    }
  }
  return result;
}
// Someone removed from a household keeps the changes they made there and never sent, and can take them out.
async function findLeftBehind(accountId) {
  const found = [];
  for (const id of await db.savedFor(accountId)) {
    if (budgets.some((b) => b.id === id)) continue;
    try {
      const saved = await db.get(`state:${accountId}:${id}`);
      if (saved.pending.length || saved.conflict)
        found.push({ id, name: saved.working.name, count: saved.pending.length });
    } catch {
      // Without its key the record cannot be read. It stays on the phone untouched.
    }
  }
  leftBehind = found;
}
const leftBehindMarkup = () =>
  leftBehind
    .map(
      (left) =>
        `<section class="warning-box"><h2>Unsent work for ${esc(left.name)}</h2><p>You can no longer open this household. ${left.count === 1 ? 'One change' : `${left.count} changes`} made on this phone never reached it.</p><div class="stack">${button('Export encrypted backup', 'export-left', 'secondary wide', `data-id="${esc(left.id)}"`)}${button('Remove from this phone', 'remove-left', 'quiet-button danger', `data-id="${esc(left.id)}"`)}</div></section>`
    )
    .join('');
async function loadHousehold() {
  const epoch = ++contextEpoch,
    accountId = user.id;
  transitioning = true;
  transitionScreen();
  const current = () => activeContext(epoch, accountId),
    selectionKey = `selection:${accountId}`,
    pendingKey = `create-pending:${accountId}`;
  clearHousehold();
  budgets = [];
  leftBehind = [];
  let problem = '';
  try {
    let selection = await db.get(selectionKey);
    if (!current()) return;
    try {
      const listed = (await api('/budgets')).budgets;
      if (!current()) return;
      budgets = checkedBudgets(listed);
      await db.put(
        `households:${accountId}`,
        budgets.map(({ id, name, role, revision }) => ({ id, name, role, revision }))
      );
      const pending = await db.get(pendingKey);
      if (!current()) return;
      if (pending)
        try {
          const created = await finishCreation(pending, current);
          if (!current()) return;
          selection = pending.id;
          await db.put(selectionKey, selection);
          if (!current()) return;
          await db.remove(pendingKey);
          if (!current()) return;
          if (!budgets.some((b) => b.id === selection)) budgets.push(created);
        } catch (error) {
          // A household the service will not create must not keep the others from opening.
          if (!current()) return;
          problem = `“${pending.name}” has not been created yet: ${error.message}`;
        }
      await findLeftBehind(accountId);
      if (!current()) return;
    } catch (error) {
      if (!current()) return;
      // A service that answers with its own failure must not hide the budget saved on this phone.
      if (!isUnavailable(error)) throw error;
      if (!selection) {
        if (!(error instanceof OfflineError)) syncError = error.message;
        return;
      }
      const meta = await db.get(`budget:${accountId}:${selection}`),
        others = (await db.get(`households:${accountId}`)) || [];
      if (!current() || !meta) return;
      if (meta.id !== selection)
        throw Error('The saved household could not be verified. Reconnect to select it again.');
      budgets = checkedBudgets([meta, ...others.filter((b) => b.id !== selection)]);
    }
    if (budgets.length) await openBudget(budgets.find((b) => b.id === selection)?.id || budgets[0].id, epoch);
    if (problem && state) notify(problem);
    else if (problem) syncError = problem;
  } catch (error) {
    if (current()) syncError = error.message;
  } finally {
    if (current()) {
      transitioning = false;
      render();
    }
  }
}
async function openBudget(id, epoch = ++contextEpoch) {
  const accountId = user.id,
    cacheKey = `state:${accountId}:${id}`,
    metaKey = `budget:${accountId}:${id}`,
    cryptoKey = `key:${accountId}:${id}`,
    current = () => activeContext(epoch, accountId);
  if (!budgets.some((b) => b.id === id)) throw Error('Choose a listed household.');
  transitioning = true;
  transitionScreen();
  clearHousehold();
  try {
    const candidateKey = await db.get(cryptoKey),
      syncedAt = await db.get(`synced:${accountId}:${id}`),
      meta = budgets.find((b) => b.id === id);
    if (!current()) return;
    if (!candidateKey) {
      budget = meta;
      transitioning = false;
      render();
      requestKey(id);
      return;
    }
    const cached = await db.get(cacheKey),
      household = await db.get(`household:${accountId}:${id}`);
    if (!current()) return;
    let nextState,
      nextBudget = meta;
    if (cached) {
      checkedSnapshot(cached.baseline, id);
      for (const edit of cached.pending) checkedSnapshot(edit.snapshot, id);
      if (cached.conflict) checkedSnapshot(cached.conflict.snapshot, id);
      nextState = new SyncState(cached, (value) => db.put(cacheKey, value));
    } else {
      const remote = await api(`/budgets/${id}`);
      if (!current()) return;
      const snapshot = await readRemote(remote, candidateKey, id);
      if (!current()) return;
      nextState = new SyncState({ ...remote, snapshot }, (value) => db.put(cacheKey, value));
      await db.put(cacheKey, nextState.value);
      if (!current()) return;
      nextBudget = remote;
    }
    await db.put(`selection:${accountId}`, id);
    if (!current()) return;
    await db.put(metaKey, nextBudget);
    if (!current()) return;
    state = nextState;
    budget = nextBudget;
    key = candidateKey;
    members = household?.members || [];
    passcodeSet = household?.passcodeSet ?? null;
    lastStoredSync = lastSync = syncedAt;
    selectedDate = householdToday(nextState.value.working.timeZone);
    transitioning = false;
    render();
    if (!isOffline() && page === 'settings')
      void loadMembers().catch((e) => {
        if (current()) fail(e);
      });
    if (!isOffline() && page === 'activity')
      void loadActivity().catch((e) => {
        if (current()) fail(e);
      });
    await synchronize();
  } finally {
    if (current()) {
      transitioning = false;
      render();
    }
  }
}
function requestKey(id) {
  const epoch = contextEpoch,
    accountId = user.id,
    current = () => activeContext(epoch, accountId);
  const choices = budgets.some((b) => b.id === id)
    ? budgets
    : [{ id, name: budget?.id === id ? budget.name || 'Saved household' : 'Saved household' }];
  let useKey = false; // the passcode is the everyday way in; the key stays one tap away
  const form = () =>
    `<p class="lead">Choose the household you want to open. ${useKey ? 'Enter its recovery key.' : 'Enter its passcode — the words its owner chose.'} The service never receives it.</p><form><label for="unlock-household">Household</label><select id="unlock-household" name="household" required>${choices.map((b) => `<option value="${esc(b.id)}" ${b.id === id ? 'selected' : ''}>${esc(b.name)}</option>`).join('')}</select>${useKey ? '<label>Recovery key<textarea name="recoveryKey" required autocomplete="off" spellcheck="false"></textarea></label><p class="help">The key is saved as a nonextractable device key in this browser. Keep the original key in your password manager for another device.</p>' : '<label>Household passcode<input name="passcode" type="password" required autocomplete="off"><small>The words chosen when the household was created or set by its owner.</small></label><p class="help">The passcode unwraps the household key on this device; the key is saved here afterwards.</p>'}<button type="button" class="quiet-button" data-action="unlock-mode">${useKey ? 'Use the household passcode instead' : 'Use the recovery key instead'}</button>${footer('Unlock budget')}</form>`;
  const submit = async (data, form) => {
    const active = () => current() && sheet.open && form.isConnected;
    if (!active()) return;
    const selected = data.get('household');
    if (!choices.some((b) => b.id === selected)) throw Error('Choose a listed household.');
    let text, candidate;
    if (useKey) {
      text = data.get('recoveryKey').trim();
      candidate = await importRecoveryKey(text);
    } else {
      const record = await api(`/budgets/${selected}/passcode`);
      if (!active()) return;
      const unwrapped = engine({
        action: 'passcode_unwrap',
        slot: record.slot,
        passcode: data.get('passcode').trim(),
        budgetId: selected
      });
      text = unwrapped.recoveryKey;
      candidate = await importRecoveryKey(text);
    }
    if (!active()) return;
    const remote = await api(`/budgets/${selected}`);
    if (!active()) return;
    await readRemote(remote, candidate, selected);
    if (!active()) return;
    await db.rememberKey(accountId, selected, candidate);
    if (!active()) return;
    sheet.close();
    await openBudget(selected, ++contextEpoch);
  };
  const show = (previous) => {
    modal('Unlock your household', form(), submit);
    const picker = sheet.querySelector('#unlock-household');
    if (previous && previous !== picker.value) picker.value = previous;
    sheet.querySelector('[data-action="unlock-mode"]').onclick = () => {
      const chosen = picker.value;
      useKey = !useKey;
      show(chosen);
    };
  };
  show();
}
async function synchronize() {
  if (!writerLease || transitioning || !state || !key || !user || state.value.conflict || !navigator.onLine)
    return;
  if (syncBusy === state) return;
  const { state: localState, key: localKey, id, accountId, current } = captureDocument();
  const metaKey = `budget:${accountId}:${id}`;
  const synced = async () => {
    const time = Date.now();
    if (!lastStoredSync || time - lastStoredSync >= 60000 || syncAsked || syncError) {
      await db.put(`synced:${accountId}:${id}`, time);
      if (current()) lastStoredSync = time;
    }
    if (current()) lastSync = time;
    syncFailures = syncRetryAt = 0;
    signInNeeded = false;
  };
  const stamp = () =>
    JSON.stringify([
      localState.value.revision,
      localState.value.pending.length,
      localState.value.conflict?.revision,
      syncError,
      budget?.role,
      isOffline()
    ]);
  const beforeRender = stamp();
  syncBusy = localState;
  try {
    while (current() && localState.value.pending.length) {
      const request = await localState.prepare((snapshot, revision) =>
        sealSnapshot(snapshot, localKey, id, revision)
      );
      if (!current() || !request) return;
      let accepted, conflict, earlier;
      try {
        accepted = await api(`/budgets/${id}/commits`, request);
      } catch (error) {
        if (!current()) return;
        if (error.status === 409 && error.code === 'revision_conflict' && error.current)
          conflict = error.current;
        else if (error.status === 409 && error.code === 'operation_reused') {
          // This edit got through before, but the phone lost its last save and sealed the edit again.
          // It counts as accepted if the service still holds it; otherwise both versions need a review.
          const stored = await api(`/budgets/${id}/history/${request.expectedRevision + 1}`).catch((e) => {
            if (e.status === 404) return null;
            throw e;
          });
          if (!current()) return;
          earlier = stored?.operationId === request.operationId;
          if (earlier) accepted = stored;
          else conflict = await api(`/budgets/${id}`);
        } else throw error;
      }
      if (!current()) return;
      if (conflict) {
        // Asking for a review now would make the open form unsaveable. The edit stays queued until it closes.
        if (sheet.open && sheet.dirtyDraft) {
          syncWaiting = true;
          syncRetryAt = Date.now() + 15000;
          return;
        }
        const snapshot = await readRemote(conflict, localKey, id);
        if (!current()) return;
        await localState.receive({ ...conflict, snapshot }, request.expectedRevision);
        if (current()) syncError = '';
        return;
      }
      if (
        accepted.operationId !== request.operationId ||
        accepted.revision !== request.expectedRevision + 1 ||
        (!earlier &&
          (accepted.payload?.iv !== request.payload.iv || accepted.payload?.data !== request.payload.data))
      ) {
        throw Error('The service did not confirm this exact edit. Your changes are still queued.');
      }
      const snapshot = await readRemote(accepted, localKey, id);
      if (!current()) return;
      await localState.ack({ ...accepted, snapshot });
      if (!current()) return;
      await db.put(metaKey, accepted);
      if (!current()) return;
      budget = accepted;
      await synced();
    }
    if (!current() || sheet.open) return;
    // Automatic checks ask for the revision alone and download the encrypted budget only when it
    // differs. Sync now always downloads and verifies everything. A service without this route (404) gets
    // the full download; any other failure would only repeat there.
    if (!syncAsked && budget?.payload && budget.revision === localState.value.revision) {
      try {
        const polled = await api(`/budgets/${id}/revision`);
        if (!current() || sheet.open) return;
        if (
          polled?.id === id &&
          polled.revision === localState.value.revision &&
          polled.updatedAt === budget.updatedAt
        ) {
          syncError = '';
          await synced();
          return;
        }
      } catch (error) {
        if (!current() || sheet.open) return;
        if (error.status !== 404) throw error;
      }
    }
    const known = localState.value.revision,
      remote = await api(`/budgets/${id}`);
    if (!current() || sheet.open) return;
    if (remote?.id !== id || !Number.isSafeInteger(remote.revision) || remote.revision < 1)
      throw Error('The service returned an invalid budget. Your local copy was kept.');
    // Avoid decrypting and rewriting a large unchanged device queue every four seconds.
    // A manual sync still performs a complete end-to-end verification.
    if (
      !syncAsked &&
      remote.revision === localState.value.revision &&
      budget?.payload &&
      budget.revision === remote.revision &&
      remote.payload?.data === budget.payload.data &&
      remote.payload?.iv === budget.payload.iv &&
      remote.role === budget.role
    ) {
      syncError = '';
      await synced();
      return;
    }
    const snapshot = await readRemote(remote, localKey, id);
    if (!current() || sheet.open) return;
    await localState.receive({ ...remote, snapshot }, known);
    if (!current() || localState.value.conflict) {
      if (current()) syncError = '';
      return;
    }
    await db.put(metaKey, remote);
    if (!current()) return;
    budget = remote;
    syncError = '';
    await synced();
    if (current() && page === 'activity' && !sheet.open) void loadActivity().catch(() => {});
  } catch (error) {
    // After a failed attempt the timer waits longer before the next one, up to a minute. An edit, Sync now,
    // reopening the app or the connection coming back still tries at once.
    syncFailures++;
    syncRetryAt =
      Date.now() + Math.max(Math.min(4000 * 2 ** syncFailures, 60000), (error.retryAfter || 0) * 1000);
    if (current() && !(error instanceof OfflineError)) {
      signInNeeded = error.status === 401;
      syncError =
        error.code === 'account_changed'
          ? `This phone is now signed in to another account. Sign in as ${user.username} again to sync.`
          : error.status === 401
            ? 'Your session expired. Your local work is safe. Sign in again to sync.'
            : error.status === 404
              ? 'Access is no longer available. Your pending work remains on this device. Export a backup for recovery.'
              : error.message;
    }
  } finally {
    if (syncBusy === localState) syncBusy = null;
    if (current() && beforeRender !== stamp()) render();
    else refreshStatus();
  }
}
async function applyCommand(command, summary = 'Entry updated') {
  if (transitioning || !state || !key) throw Error('Unlock a household before editing.');
  const epoch = contextEpoch,
    accountId = user.id,
    localState = state,
    localToday = today(),
    id = budget.id,
    current = () => activeContext(epoch, accountId) && state === localState && budget?.id === id;
  if (localState.value.conflict) throw Error('Review the conflict before making another edit.');
  const operationId = crypto.randomUUID();
  const undoable = await localState.mutate(
    (snapshot) => {
      if (!current()) throw Error('The active household changed. Reopen the entry before saving.');
      const next = engine({ action: 'apply', snapshot, today: localToday, command, operationId });
      assertSyncSnapshot(next, id);
      return next;
    },
    { command, operationId },
    summary,
    operationId,
    { undoable: true }
  );
  if (!current()) return;
  sheet.close();
  render();
  notify('Saved on this device', undoable ? operationId : undefined);
  void synchronize();
}
// An undo is an ordinary new edit, so it queues and syncs offline exactly as a save does.
async function undoEdit(id) {
  if (transitioning || !state || !key) throw Error('Unlock a household before editing.');
  const context = captureDocument(),
    result = await context.state.undo(id, (snapshot, entry) => {
      if (!context.current()) throw Error('The active household changed.');
      const next = engine({
        action: 'apply',
        snapshot,
        today: context.today,
        command: entry.command,
        operationId: entry.operationId
      });
      assertSyncSnapshot(next, context.id);
      return next;
    });
  if (!context.current()) return;
  render();
  notify(result.ok ? 'Undone on this device' : result.message);
  if (result.ok) void synchronize();
}
// Only full names such as America/Toronto, which every device reads alike. Short ones like PST are not known on Windows.
function timeZones() {
  const own = Intl.DateTimeFormat().resolvedOptions().timeZone,
    named = (zone) => zone === 'UTC' || /^[A-Za-z_]+\/[A-Za-z0-9_+\/-]+$/.test(zone),
    known = Intl.supportedValuesOf?.('timeZone') || [];
  return [...new Set([own, ...known, 'UTC'])].filter(named).sort();
}
async function createBudget() {
  const epoch = contextEpoch,
    accountId = user.id,
    current = () => activeContext(epoch, accountId),
    pendingKey = `create-pending:${accountId}`;
  const pending = await db.get(pendingKey);
  if (!current()) return;
  if (pending) {
    modal(
      'Finish the last household first',
      `<p class="lead">“${esc(pending.name)}” was started on this phone, but the service has not confirmed it.</p><div class="stack">${button('Try again', 'retry-create', 'primary wide')}${button('Drop it', 'abandon-create', 'quiet-button danger')}</div>`
    );
    return;
  }
  modal(
    'Start your household',
    `<form><label>Household name<input name="name" required maxlength="100" placeholder="Our household"></label><label>Household time zone<select name="timeZone" required>${timeZones()
      .map(
        (zone) =>
          `<option ${zone === Intl.DateTimeFormat().resolvedOptions().timeZone ? 'selected' : ''}>${esc(zone)}</option>`
      )
      .join('')}</select><small>All devices use this zone for “today”.</small></label><label>Household passcode<input name="passcode" type="password" required autocomplete="new-password" minlength="8"><small>Three or more unrelated words. Every member uses it to unlock on a new device.</small></label><label>Confirm passcode<input name="confirm" type="password" required autocomplete="new-password" minlength="8"></label>${footer('Create recovery key')}</form>`,
    async (data) => {
      if (!current()) return;
      const passcode = data.get('passcode').trim();
      if (passcode.length < 8) throw Error('Use at least 8 characters — three or more unrelated words.');
      if (passcode !== data.get('confirm').trim()) throw Error('The two passcodes do not match.');
      const name = data.get('name').trim(),
        timeZone = data.get('timeZone').trim(),
        id = crypto.randomUUID(),
        localToday = householdToday(timeZone),
        snapshot = engine({ action: 'new', id, name, timeZone, today: localToday }),
        recovery = await generateRecoveryKey(),
        candidate = await importRecoveryKey(recovery);
      if (!current()) return;
      const slot = engine({ action: 'passcode_wrap', recoveryKey: recovery, passcode, budgetId: id }).slot;
      modal(
        'Keep this recovery key',
        `<p class="lead">This key is the household's emergency backup. Save it in a password manager; you only need it if the passcode is ever lost or changed by mistake.</p>${secretCode(recovery)}<form><label class="check"><input type="checkbox" name="saved" required>I saved the recovery key somewhere safe.</label><p class="help">The service cannot recover a lost key or passcode. Your budget stays encrypted.</p>${footer('Create encrypted household')}</form>`,
        async () => {
          if (!current()) return;
          const payload = await sealSnapshot(snapshot, candidate, id, 1),
            request = { id, name, payload, slot };
          if (!current()) return;
          await db.put(`key:${accountId}:${id}`, candidate);
          if (!current()) return;
          await db.put(pendingKey, request);
          if (!current()) return;
          const result = await finishCreation(request, current);
          if (!current()) return;
          await db.put(`selection:${accountId}`, id);
          if (!current()) return;
          await db.remove(pendingKey);
          if (!current()) return;
          sheet.close();
          budgets.push(result);
          page = 'today';
          await openBudget(id, ++contextEpoch);
        }
      );
    }
  );
}
function joinBudget() {
  const epoch = contextEpoch,
    accountId = user.id,
    current = () => activeContext(epoch, accountId);
  modal(
    'Join a household',
    `<form><label>Private invitation code<input name="code" required autocomplete="off" autocapitalize="none" autocorrect="off" spellcheck="false"></label><p class="help">Ask the owner for the household passcode (or its recovery key) as well. Invitation codes grant membership; they do not decrypt your budget.</p>${footer('Accept invitation')}</form>`,
    async (data) => {
      if (!current()) return;
      const accepted = await api('/invites/accept', { code: data.get('code').trim() });
      if (!current()) return;
      await db.put(`selection:${accountId}`, accepted.budgetId);
      if (!current()) return;
      sheet.close();
      await loadHousehold();
    }
  );
}
function paymentForm(record, transaction, date, { single, count }) {
  const p = record?.payment || {},
    amount = transaction?.amount ?? p.amount ?? 0,
    once = !record || isOneTime(p),
    ends = once ? 16 : p.flags & 240,
    on = dateLabel(date, { month: 'short', day: 'numeric' }),
    categories = [
      ...new Set(state.value.working.payments.map((r) => r.payment.category).filter(Boolean))
    ].sort((a, b) => a.localeCompare(b));
  return `<form id="payment-form" data-draft data-start="${dateInput(p.start_date || date)}">
 ${record ? `<p class="edit-context"><strong>${esc(p.description)}</strong>, ${esc(dateLabel(date, { weekday: 'short', month: 'short', day: 'numeric', year: 'numeric' }))}</p>` : ''}${record && !single ? `<label>Apply changes to<select name="scope"><option value="one">This date only</option><option value="future">This date and later</option><option value="all">Whole series</option></select><small data-scope-hint></small></label>` : ''}
 <div class="split"><label>Entry type<select name="kind"><option value="expense" ${amount <= 0 ? 'selected' : ''}>Expense</option><option value="income" ${amount > 0 ? 'selected' : ''}>Income</option></select></label><label>Amount<input name="amount" inputmode="decimal" type="text" maxlength="32" autocomplete="off" required value="${record ? esc(moneyInput(Math.abs(amount))) : ''}" placeholder="0.00"></label></div>
 ${record ? `<div data-occurrence-fields><label>Paid status<select name="flag"><option value="^" ${transaction?.flag !== ';' && transaction?.flag !== '#' ? 'selected' : ''}>Not marked paid</option><option value=";" ${transaction?.flag === ';' ? 'selected' : ''}>Paid</option><option value="#" ${transaction?.flag === '#' ? 'selected' : ''}>Important</option></select></label></div>` : ''}
 <div data-series-fields><label>Description<input name="description" required maxlength="500" value="${esc(p.description || '')}" placeholder="Groceries, payday, rent…"></label><div class="split"><label>Date<input name="date" type="date" min="1000-01-01" max="9999-12-31" required value="${dateInput(date)}"></label><label>Category<input name="category" list="categories" maxlength="200" autocomplete="off" value="${esc(p.category || '')}" placeholder="Optional"></label></div><datalist id="categories">${categories.map((c) => `<option value="${esc(c)}"></option>`).join('')}</datalist></div>
 <label>${record && !single ? `Note for ${esc(on)}` : 'Note'}<textarea name="note" maxlength="5000" placeholder="Optional">${esc(transaction?.note || '')}</textarea></label>
 <div data-series-fields>
 <label>Repeats<select name="repeat"><option value="once" ${once ? 'selected' : ''}>One time</option><option value="repeat" ${once ? '' : 'selected'}>Recurring</option></select></label>
 <fieldset class="recurrence-fields" data-recurrence><legend>Schedule</legend>
 <div class="split"><label>Every<input name="frequency" type="number" inputmode="numeric" min="1" max="100000" value="${p.frequency || 1}" required></label><label>Period<select name="freq_type">${[
   ['d', 'Days'],
   ['w', 'Weeks'],
   ['m', 'Months'],
   ['y', 'Years'],
   ['W', 'Same weekday each month'],
   ['L', lastWeekdayLabel(dateInput(p.start_date || date))]
 ]
   .map(
     ([value, label]) =>
       `<option value="${value}" ${value === (p.freq_type || 'm') ? 'selected' : ''}>${label}</option>`
   )
   .join('')}</select><small data-repeat-hint></small></label></div><label>Ends<select name="end_mode">${[
   [16, 'No end date'],
   [32, 'On a date'],
   [48, 'After a count'],
   [64, 'When loan is paid']
 ]
   .map(([value, label]) => `<option value="${value}" ${value === ends ? 'selected' : ''}>${label}</option>`)
   .join(
     ''
   )}</select></label><div class="split"><label>End date<input name="end_date" type="date" min="1000-01-01" max="9999-12-31" required value="${dateInput(ends === 32 ? p.end_date : date)}"></label><label>Number of payments<input name="n_pays" type="number" inputmode="numeric" min="1" max="4000000" value="${ends === 48 ? p.n_pays : count}" required><small>${once ? '' : 'Counted from the first one.'}</small></label></div><div class="split"><label>Loan amount<input name="loan_amount" type="text" inputmode="decimal" maxlength="32" autocomplete="off" required placeholder="0.00" value="${p.loan_amount ? esc(moneyInput(p.loan_amount)) : ''}"></label><label>Grace period (days)<input name="grace_period_days" type="number" inputmode="numeric" min="0" max="100000" value="${p.grace_period_days || 0}"></label></div>
 </fieldset><details><summary>More entry options</summary>
 ${[
   [1, 'Move payments off weekends'],
   [2, 'Tentative estimate'],
   [4, 'Pay early'],
   [8, 'Reminder'],
   [256, 'Carry changed amounts forward']
 ]
   .map(
     ([bit, label]) =>
       `<label class="check"><input name="bit-${bit}" type="checkbox" ${p.flags & bit ? 'checked' : ''}>${label}</label>`
   )
   .join(
     ''
   )}<label class="check"><input name="disabled" type="checkbox" ${p.disabled ? 'checked' : ''}>${single || !record ? 'Leave out of the balance' : 'Disable series'}</label>
 </details></div>
 ${record ? '<div class="warning-box" data-date-preview role="status" hidden></div>' : ''}${footer(record ? 'Save changes on this device' : 'Add entry on this device')}</form>`;
}
const firstDate = 10000101,
  lastDate = 99991231,
  near = (date, days) =>
    date <= 10010101 && days < 0
      ? firstDate
      : date >= 99981231 && days > 0
        ? lastDate
        : offsetDate(date, days);
// True when a record shows a single entry in all. A one-time record can also hold added or moved dates.
function isSingle({ id, payment }) {
  if (!isOneTime(payment)) return false;
  const all = [payment.start_date, ...(payment.opt || []).map((o) => o.date)],
    from = near(Math.min(...all), -7),
    to = near(Math.max(...all), 7);
  return paymentDates(state.value.working, [id], from, to, engine, today()).length === 1;
}
// How many payments the schedule itself has made up to a date, skipped and changed ones included.
function paymentsThrough({ id, payment }, date) {
  if (isOneTime(payment)) return 12;
  const working = state.value.working,
    regular = {
      ...working,
      payments: working.payments.map((r) => (r.id === id ? { ...r, payment: { ...r.payment, opt: [] } } : r))
    };
  const from = near(payment.start_date, -7);
  return from > date ? 1 : Math.max(1, paymentDates(regular, [id], from, date, engine, today()).length);
}
// A trial save on the current budget: nothing is kept, and an edit the engine refuses shows its message on the form.
function trialSave(command) {
  const working = state.value.working,
    trial = engine({
      action: 'apply',
      snapshot: working,
      today: today(),
      command,
      operationId: crypto.randomUUID()
    }),
    added = trial.payments.find((p) => !working.payments.some((q) => q.id === p.id))?.id;
  return { trial, added };
}
function datePreview(command, scope, date, original) {
  const when = command.payment.start_date,
    end = near(Math.max(date, when), 800),
    from = near(Math.min(original.start_date, when), -7),
    { trial, added } = trialSave(command),
    off = Boolean(command.payment.disabled);
  return dateMovePreview({
    scope,
    before: paymentDates(state.value.working, [command.id], from, end, engine, today()),
    after: paymentDates(trial, [command.id, added], from, end, engine, today()),
    when,
    date,
    label: (n) => dateLabel(n, { month: 'short', day: 'numeric', year: 'numeric' }),
    switched: off === Boolean(original.disabled) ? null : off ? 'off' : 'on'
  });
}
function editEntry(id, date) {
  const record = id ? state.value.working.payments.find((p) => p.id === id) : null;
  if (id && !record) throw Error('This entry is no longer available.');
  const transaction = id ? forecast(date, date).days[0]?.transactions.find((t) => t.id === id) : null,
    original = record?.payment,
    shown = transaction?.amount ?? original?.amount,
    single = Boolean(record && isSingle(record));
  let confirmed = null,
    typed = false;
  const initial = new Map();
  // The fields a scope saves. The rest may differ without being part of the save.
  const saved = (form) =>
    form.elements.namedItem('scope')?.value === 'one'
      ? ['kind', 'amount', 'note', 'flag']
      : Array.from(form.elements, (field) => field.name).filter(
          (name) => name && name !== 'scope' && (single || name !== 'flag')
        );
  modal(
    record ? 'Edit entry' : 'Add an entry',
    paymentForm(record, transaction, date, { single, count: record ? paymentsThrough(record, date) : 12 }),
    async (data, form) => {
      const entered = parseMoney(data.get('amount'), { typed: typed || !record }),
        scope = data.get('scope');
      if (entered === 0 && (typed || !record)) throw Error('Enter an amount greater than zero.');
      if (record && !typed && saved(form).every((name) => formValues(form, [name]) === initial.get(name))) {
        sheet.close();
        notify('Nothing was changed.');
        return;
      }
      if (record && scope === 'one') {
        await applyCommand(
          {
            type: 'transaction',
            id,
            date,
            amount: entered * (data.get('kind') === 'expense' ? -1 : 1),
            note: data.get('note').trim(),
            flag: data.get('flag'),
            scope: 'one'
          },
          'Entry edited for one date'
        );
        return;
      }
      if (!data.get('description').trim()) throw Error('Enter a description.');
      const command = paymentCommand(data, { id: record?.id, original, shown, date, typed, single }),
        when = dateNumber(data.get('date'));
      settleDates(command, date, when, (trial) => {
        const { trial: result, added } = trialSave(trial);
        return paymentDates(result, [added ?? trial.id], near(when, -45), near(when, 45), engine, today());
      });
      // As on Windows, a change that rewrites other dates needs a second, informed Apply.
      if (
        record &&
        !single &&
        changesSchedule(original, command.payment) &&
        confirmed !== JSON.stringify(command)
      ) {
        const text = datePreview(command, scope, date, original);
        if (text) {
          const preview = form.querySelector('[data-date-preview]'),
            submit = form.querySelector('[type=submit]');
          preview.textContent = text;
          preview.hidden = false;
          submit.textContent = scope === 'all' ? 'Apply to all dates' : `Apply from ${dateLabel(date)}`;
          confirmed = JSON.stringify(command);
          preview.scrollIntoView({ block: 'nearest' });
          return;
        }
      }
      await applyCommand(
        command,
        record ? (single ? 'Entry edited' : 'Recurring entry edited') : 'Entry added'
      );
    }
  );
  const form = sheet.querySelector('form'),
    saveLabel = form.querySelector('[type=submit]').textContent;
  bindEditorScope(form);
  for (const { name } of form.elements) if (name) initial.set(name, formValues(form, [name]));
  form.elements.namedItem('amount').addEventListener('input', () => {
    typed = true;
  });
  form.addEventListener('input', () => {
    const preview = form.querySelector('[data-date-preview]');
    if (preview?.hidden === false) {
      confirmed = null;
      preview.hidden = true;
      form.querySelector('[type=submit]').textContent = saveLabel;
    }
  });
  if (!record) form.elements.namedItem('amount').focus({ preventScroll: true });
}
function entryDetails(id, date) {
  const record = state.value.working.payments.find((p) => p.id === id),
    transaction = forecast(date, date).days[0]?.transactions.find((t) => t.id === id);
  if (!record || !transaction) throw Error('This occurrence is no longer available.');
  modal(
    transaction.description,
    `<div class="row"><span class="lead">${esc(dateLabel(date, { weekday: 'long', month: 'long', day: 'numeric' }))}</span><strong class="${transaction.amount >= 0 ? 'income' : ''}">${esc(money(transaction.amount))}</strong></div><p class="lead">${esc(transaction.note || record.payment.category || 'No note')}</p><div class="stack">${button(transaction.flag === ';' ? 'Mark unpaid' : 'Mark paid', 'paid', 'primary wide', `data-id="${esc(id)}" data-date="${date}"`)}${button('Edit entry', 'edit', 'secondary wide', `data-id="${esc(id)}" data-date="${date}"`)}${button('Move this occurrence', 'move', 'secondary wide', `data-id="${esc(id)}" data-date="${date}"`)}${button(isSingle(record) ? 'Delete entry' : 'Delete occurrence or series', 'delete', 'quiet-button danger', `data-id="${esc(id)}" data-date="${date}"`)}</div><p class="help">${record.payment.flags & 2 ? 'Tentative estimate. ' : ''}${(record.payment.flags & 240) === 64 ? 'Loan payoff is calculated by the engine. ' : ''}Changes remain local until the service acknowledges them.</p>`
  );
}
function deleteEntry(id, date) {
  const record = state.value.working.payments.find((p) => p.id === id);
  if (!record) throw Error('This entry is no longer available.');
  const { payment } = record;
  if (isSingle(record)) {
    modal(
      'Delete entry',
      `<form><p class="lead">Delete ${esc(payment.description)} on ${esc(dateLabel(date))}? You can undo this from Activity.</p>${footer('Delete on this device')}</form>`,
      () => applyCommand({ type: 'delete', id }, 'Entry deleted')
    );
    return;
  }
  modal(
    'Delete entry',
    `<form><p class="lead">Choose which part of ${esc(payment.description)} to remove. Removing the whole series also changes your past balances.</p><label>Remove<select name="scope"><option value="one">Only ${esc(dateLabel(date))}</option><option value="future">${esc(dateLabel(date))} and later</option><option value="all">Whole series</option></select></label>${footer('Delete on this device')}</form>`,
    async (data) => {
      const scope = data.get('scope'),
        from = near(Math.min(payment.start_date, ...(payment.opt || []).map((o) => o.date)), -7),
        before = near(date, -1);
      // Ending keeps every earlier payment. Without any there is nothing to keep, so the entry goes.
      if (
        scope === 'future' &&
        from < date &&
        paymentDates(state.value.working, [id], from, before, engine, today()).length
      )
        await applyCommand({ type: 'end', id, date: before }, 'Entry ended');
      else await applyCommand({ type: 'delete', id, ...(scope === 'one' && { date }) }, 'Entry deleted');
    }
  );
}
function moveEntry(id, date) {
  const transaction = forecast(date, date).days[0].transactions.find((t) => t.id === id);
  modal(
    'Move this occurrence',
    `<form data-draft><label>Move to<input name="date" type="date" min="1000-01-01" max="9999-12-31" required value="${dateInput(date)}"></label><p class="help">Its amount, paid flag, note and highlight move together.</p>${footer('Move occurrence')}</form>`,
    (data) => {
      const to = dateNumber(data.get('date'));
      if (to === date) throw Error('Choose a different date.');
      return applyCommand({ type: 'move', id, from: date, to, amount: transaction.amount }, 'Entry moved');
    }
  );
}
function balanceDialog() {
  const date = page === 'today' ? today() : selectedDate || today(),
    day = forecast(date, date).days[0],
    existing = day?.adjusted ? day.closingBalance : null,
    set = existing !== null;
  modal(
    set ? 'Change balance' : 'Set balance',
    `<form data-draft><p class="lead">Use the amount from your bank. Later days build from this figure.</p><label>Balance on ${esc(dateLabel(date))}<input name="amount" type="text" inputmode="decimal" maxlength="32" autocomplete="off" required placeholder="0.00" value="${set ? esc(moneyInput(existing)) : ''}"></label>${footer()}${set ? button('Remove this balance', 'remove-balance', 'quiet-button danger', `type="button" data-date="${date}"`) : ''}</form>`,
    async (data) => {
      const command = balanceCommand(date, data.get('amount'), existing);
      if (!command) {
        sheet.close();
        notify('Nothing was changed.');
        return;
      }
      await applyCommand(command, 'Balance updated');
    }
  );
}
function dayNote() {
  const date = selectedDate || today(),
    note = forecast(date, date).days[0]?.note;
  modal(
    'A note for this day',
    `<form data-draft><label>${esc(dateLabel(date))}<textarea name="note" maxlength="10000">${esc(note || '')}</textarea></label>${footer()}</form>`,
    async (data) => {
      const text = data.get('note').trim();
      if (text === (note || '').trim()) {
        sheet.close();
        notify('Nothing was changed.');
      } else await applyCommand({ type: 'day_note', date, note: text || null }, 'Day note updated');
    }
  );
}
async function download(filename, value, type = 'application/json') {
  const url = URL.createObjectURL(
    new Blob([typeof value === 'string' ? value : JSON.stringify(value, null, 2)], { type })
  );
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.append(a);
  await new Promise((resolve) => setTimeout(resolve, 0));
  a.click();
  setTimeout(() => {
    a.remove();
    URL.revokeObjectURL(url);
  }, 30000);
}
function exportBudget() {
  const context = captureDocument();
  modal(
    'Export a budget file',
    `<form><p class="lead">Open this copy in Budget Calendar on Windows. A file password is separate from your household passcode.</p>
  <label class="check"><input type="checkbox" name="protect" checked>Protect this file with a password</label>
  <div data-password><label>File password<input name="password" type="password" required autocomplete="new-password" minlength="8" maxlength="256"></label>
  <label>Confirm file password<input name="confirm" type="password" required autocomplete="new-password" maxlength="256"></label></div>
  <p class="warning-box" hidden>Anyone with this file will be able to read your financial data.</p>${footer('Download .bgt file')}</form>`,
    async (data) => {
      if (!context.current()) return;
      let password;
      if (data.has('protect')) {
        password = data.get('password');
        if (password.trim().length < 8) throw Error('Choose a password of at least 8 characters.');
        if (password !== data.get('confirm')) throw Error('The file passwords do not match.');
      } else if (!confirm('Download an unprotected copy of your budget?')) return;
      const { text } = engine({
        action: 'export',
        snapshot: context.state.value.working,
        today: context.today,
        password
      });
      await download('household-export.bgt', text, 'application/octet-stream');
      if (context.current()) sheet.close();
    }
  );
  const toggle = sheet.querySelector('[name=protect]');
  toggle.onchange = () => {
    sheet.querySelector('[data-password]').hidden = !toggle.checked;
    sheet.querySelectorAll('[type=password]').forEach((input) => (input.disabled = !toggle.checked));
    sheet.querySelector('.warning-box').hidden = toggle.checked;
  };
}
async function backup() {
  const context = captureDocument(),
    revision = context.state.value.revision,
    saved = await makeBackup(context.state.value, context.key, context.id);
  if (!context.current()) return;
  await download(`budget-${context.id}-r${revision}.json`, saved);
  if (context.current()) notify('Encrypted backup exported. Keep your recovery key separately.');
}
const compactText = (value) => {
  const text = String(value ?? '')
    .replace(/\s+/g, ' ')
    .trim();
  return text.length > 90 ? text.slice(0, 89) + '…' : text;
};
function reviewItem(change) {
  const { before, after, kind, ref } = change;
  const action = before === null ? 'Add' : after === null ? 'Remove' : 'Change';
  const value = after ?? before;
  const date =
    ref && kind !== 'payment' ? dateLabel(ref, { month: 'short', day: 'numeric', year: 'numeric' }) : '';
  const pair = (a, b) => (a == null ? b : b == null || a === b ? a : a + ' → ' + b);
  let label, detail;
  if (kind === 'payment') {
    label =
      pair(before && compactText(before.description), after && compactText(after.description)) || 'Entry';
    const fields = [pair(before && money(before.amount), after && money(after.amount))];
    if (before && after) {
      for (const [title, keys] of [
        ['category', ['category']],
        [
          'schedule',
          [
            'start_date',
            'end_date',
            'freq_type',
            'frequency',
            'n_pays',
            'flags',
            'grace_period_days',
            'loan_amount'
          ]
        ],
        ['status', ['flag_value', 'flag', 'disabled']],
        ['individual dates', ['opt']],
        ['notes', ['note']],
        ['colour', ['hilighting']]
      ])
        if (keys.some((k) => JSON.stringify(before[k]) !== JSON.stringify(after[k]))) fields.push(title);
    } else if (value.start_date)
      fields.push(dateLabel(value.start_date, { month: 'short', day: 'numeric', year: 'numeric' }));
    detail = fields.join(', ');
  } else if (kind === 'balance' || kind === 'note') {
    label = (kind === 'balance' ? 'Balance' : 'Day note') + ', ' + date;
    const describe = (group) =>
      group &&
      compactText(group.map((item) => (kind === 'balance' ? money(item.amount) : item.note)).join(', '));
    detail = pair(describe(before), describe(after));
  } else if (kind === 'flag' || kind === 'hilighting') {
    label = (kind === 'flag' ? 'Status' : 'Colour') + ', ' + date;
  } else {
    label = { notes: 'Budget notes', name: 'Household name', timeZone: 'Time zone' }[kind];
    detail = pair(compactText(before) || 'Empty', compactText(after) || 'Empty');
  }
  return `<li><strong>${action}: ${esc(label)}</strong>${detail ? `<span>${esc(detail)}</span>` : ''}${change.overlap ? '<b>Changed on both devices</b>' : ''}</li>`;
}

// Render a short comparison first, even for a large household. Build the
// full technical details only when the reader explicitly expands them.
function showChanges(id, title, base, candidate, other) {
  const section = sheet.querySelector('#' + id),
    changes = compareSnapshots(base, candidate, other);
  section.className = 'change-review';
  section.innerHTML = `<h3>${esc(title)} <span>(${changes.length})</span></h3>
  ${changes.length ? '<ul></ul>' : '<p class="help">No changes to entries, balances or notes.</p>'}
  <button class="quiet-button" type="button" hidden>Show more changes</button>
  <details><summary>Full record</summary><pre></pre></details>`;
  const list = section.querySelector('ul'),
    more = section.querySelector('button'),
    details = section.querySelector('details');
  let shown = 0;
  function append() {
    if (!list) return;
    const batch = changes.slice(shown, shown + 8);
    list.insertAdjacentHTML('beforeend', batch.map(reviewItem).join(''));
    shown += batch.length;
    more.hidden = shown >= changes.length;
  }
  append();
  more.onclick = () => {
    const index = shown;
    append();
    const next = list.children[index];
    next.tabIndex = -1;
    next.focus();
  };
  details.ontoggle = () => {
    section.querySelector('pre').textContent = details.open ? JSON.stringify(candidate, null, 2) : '';
  };
}
function restoreDialog() {
  const context = captureDocument();
  if (context.state.value.pending.length || context.state.value.conflict)
    throw Error('Sync or resolve pending changes before restoring a backup.');
  modal(
    'Restore a backup',
    `<form><label>Encrypted household backup<input name="backup" type="file" accept=".json,application/json" required></label><p class="help">The backup must belong to this household and use its recovery key. Restore creates a new revision. A concurrent change requires review before it can proceed.</p>${footer('Review backup')}</form>`,
    async (data) => {
      if (!context.current()) return;
      const file = data.get('backup');
      if (file.size > 16 * 1024 * 1024) throw Error('Backup is too large.');
      let saved;
      try {
        saved = JSON.parse(await file.text());
      } catch {
        throw Error('This file is not an encrypted household backup.');
      }
      if (!context.current()) return;
      const decoded = await readBackup(saved, context.key, context.id);
      if (!context.current()) return;
      const snapshot = decoded.snapshot;
      checkedSnapshot(snapshot, context.id);
      const created = typeof saved.createdAt === 'string' ? new Date(saved.createdAt) : null;
      const timestamp =
        created && Number.isFinite(created.getTime())
          ? created.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
          : 'Unknown date';
      modal(
        'Restore this snapshot?',
        `<p class="lead">Backup from ${esc(timestamp)}. Restoring creates a new household revision.</p><section id="restore-changes"></section><p class="warning-box">Other devices may have more recent changes. Check activity before restoring.</p><form>${footer('Restore as a new revision')}</form>`,
        async () => {
          if (!context.current()) return;
          if (!(await queueReplacement(snapshot, 'Snapshot restored from encrypted backup'))) return;
          sheet.close();
          notify('Restore saved locally, pending acknowledgement');
          void synchronize();
        }
      );
      showChanges('restore-changes', 'Changes if restored', context.state.value.working, snapshot);
    }
  );
}
async function queueReplacement(snapshot, summary) {
  const context = captureDocument();
  if (context.state.value.pending.length || context.state.value.conflict)
    throw Error('Resolve pending work before restoring.');
  assertSyncSnapshot(snapshot, context.id);
  const revision = context.state.value.revision,
    form = sheet.querySelector('form');
  const current = await api(`/budgets/${context.id}`);
  const active = () => context.current() && sheet.open && form?.isConnected;
  if (!active()) return false;
  if (current.id !== context.id || current.revision < revision)
    throw Error('The current household revision could not be verified. No changes were made.');
  if (current.revision !== revision || context.state.value.revision !== revision) {
    const remoteSnapshot = await readRemote(current, context.key, context.id);
    if (!active()) return false;
    await context.state.receive({ ...current, snapshot: remoteSnapshot });
    if (!active()) return false;
    sheet.close();
    render();
    notify('The household changed. Review the refreshed budget before restoring.');
    return false;
  }
  const verified = await readRemote(current, context.key, context.id);
  if (!active()) return false;
  // Also refuse a server that changed the contents under the same revision.
  await context.state.receive({ ...current, snapshot: verified });
  if (!active() || context.state.value.revision !== revision) return false;
  await context.state.edit(snapshot, { replaceSnapshot: snapshot }, summary);
  if (context.current()) render();
  return active();
}
async function reviewHistory(revision) {
  const context = captureDocument(),
    saved = await api(`/budgets/${context.id}/history/${revision}`);
  if (!context.current()) return;
  if (saved.revision !== revision) throw Error('The service returned a different revision.');
  const snapshot = await readRemote(saved, context.key, context.id);
  if (!context.current() || page !== 'activity' || sheet.open) return;
  modal(
    `Snapshot, revision ${revision}`,
    `<p class="lead">${esc(saved.author?.username)}, ${esc(new Date(saved.updatedAt).toLocaleString())}<br>${esc(snapshot.payments.length)} entries.</p><section id="history-changes"></section><p class="help">Restoring creates a new revision. Current changes are checked again before sending.</p><form>${footer('Restore this revision')}</form>`,
    async () => {
      if (!context.current()) return;
      if (!(await queueReplacement(snapshot, 'Historical snapshot restored'))) return;
      sheet.close();
      void synchronize();
    }
  );
  showChanges('history-changes', 'Changes if restored', context.state.value.working, snapshot);
}
function reviewConflict() {
  const v = state.value,
    { rewound } = v.conflict,
    edits = v.pending.length;
  modal(
    'Review both versions',
    `<p class="lead">${rewound ? `The service now holds an earlier or different revision ${v.conflict.revision}, as after restoring a backup. This phone has revision ${v.revision}${edits ? ' and your unsent edits' : ''}.` : `Another device saved revision ${v.conflict.revision} while you were editing. Here’s what changed since revision ${v.revision}.`}</p>
  <section id="local-changes"></section>
  <section id="remote-changes"></section>
  <p class="help">${rewound ? 'Sending this phone’s version replaces what the service holds, including anything others saved after the restore. ' : ''}${edits ? 'Reapply keeps unrelated household changes. Where you both edited the same entry, your edit may replace the other person’s changes.  ' : ''}Export your work first if you want a separate copy.</p>
  <p class="form-error" role="alert"></p><div class="stack">${button(edits ? 'Export my pending work first' : 'Export this phone’s version first', 'backup', 'secondary wide')}${rewound ? button('Send this phone’s version to the household', 'keep-local', 'primary wide') : ''}${edits ? button('Reapply my edits to current household', 'reapply', rewound ? 'secondary wide' : 'primary wide') : ''}${button(edits ? 'Use household version & discard local edits' : 'Use household version', 'discard', 'quiet-button danger')}</div>`
  );
  showChanges('local-changes', 'Your changes', v.baseline, v.working, v.conflict.snapshot);
  showChanges('remote-changes', 'Household changes', v.baseline, v.conflict.snapshot, v.working);
}
async function reapplyConflict(skip = false) {
  const context = captureDocument();
  try {
    if (context.state.value.pending.some((p) => p.commands.some((c) => c.replaceSnapshot)))
      throw Error(
        'A full snapshot restore cannot be merged safely. Export the local version, keep the current household, then review the backup restore again.'
      );
    const { skipped, failed } = await context.state.reapply(
      async (snapshot, entry) => {
        if (!context.current())
          throw Object.assign(Error('The active household changed. Reopen conflict review.'), {
            fatal: true
          });
        const next = engine({
          action: 'apply',
          snapshot,
          today: context.today,
          command: entry.command,
          operationId: entry.operationId
        });
        assertSyncSnapshot(next, context.id);
        return next;
      },
      undefined,
      { skip }
    );
    if (!context.current()) return;
    sheet.close();
    render();
    notify(
      failed.length
        ? `${failed.length === 1 ? 'One edit was' : `${failed.length} edits were`} left out. Your other edits are saved locally.`
        : skipped.length
          ? 'An undo was left out because that entry had changed. Your other edits are saved locally.'
          : 'Reviewed edits saved locally, pending sync'
    );
    void synchronize();
  } catch (error) {
    if (context.current()) {
      const message = sheet.querySelector('.form-error');
      if (sheet.open && message && error.failed && !skip) {
        const count = error.failed.length;
        sheet.querySelector('.not-applied')?.remove();
        message.insertAdjacentHTML(
          'beforebegin',
          `<section class="warning-box not-applied" role="alert" tabindex="-1"><strong>${count === 1 ? 'One of your edits no longer applies' : `${count} of your edits no longer apply`}</strong><ul>${error.failed.map((f) => `<li>${esc([f.name, f.summary].filter(Boolean).join(', '))}: ${esc(f.reason)}</li>`).join('')}</ul>${button(context.state.value.pending.flatMap((p) => p.commands).length > count ? 'Leave out and reapply the others' : 'Leave out', 'reapply-rest', 'secondary wide')}</section>`
        );
        sheet.querySelector('.not-applied').scrollIntoView({ block: 'nearest' });
        return;
      }
      if (sheet.open && message) message.textContent = error.message;
      else notify(error.message);
    }
  }
}
function invitation() {
  const context = captureDocument();
  modal(
    'Invite a member',
    `<form><label>Recipient username<input name="recipient" required placeholder="partner@example.com" maxlength="128" autocapitalize="none" autocorrect="off" spellcheck="false"></label><p class="help">Use the exact username they will sign in with. The invite expires after 48 hours. No email is sent; share the code yourself, and share the household passcode through a private channel.</p>${footer('Create private invitation')}</form>`,
    async (data, form) => {
      const result = await api(`/budgets/${context.id}/invites`, { recipient: data.get('recipient').trim() });
      if (!context.current() || !sheet.open || !form.isConnected) return;
      modal(
        'Invitation ready',
        `<p class="lead">For ${esc(result.invite.recipient)}. Expires ${esc(new Date(result.invite.expiresAt).toLocaleString())}.</p>${secretCode(result.code)}<p class="help">This code is displayed once. Share it manually and privately. It does not include the household passcode.</p>${button('Cancel this invitation', 'cancel-invite', 'secondary wide', `data-id="${esc(result.invite.id)}"`)}`
      );
    }
  );
}
async function loadActivity() {
  const context = captureDocument(),
    current = () => context.current() && page === 'activity';
  try {
    const result = await api(`/budgets/${context.id}/history`);
    if (!current()) return;
    history = result.history.filter((h) => Number.isSafeInteger(h.revision) && h.revision > 0);
    render();
  } catch (error) {
    if (current()) throw error;
  }
}
async function loadMembers() {
  const context = captureDocument();
  const current = () => context.current() && page === 'settings';
  try {
    const result = await api(`/budgets/${context.id}/members`);
    if (!current()) return;
    let hasPasscode = true;
    try {
      await api(`/budgets/${context.id}/passcode`);
    } catch (error) {
      if (error.status !== 404) throw error;
      hasPasscode = false;
    }
    let waiting = [];
    if (budget.role === 'owner')
      try {
        waiting = (await api(`/budgets/${context.id}/invites`)).invites || [];
      } catch (error) {
        // An older service does not list invitations.
        if (error.status !== 404) throw error;
      }
    if (!current()) return;
    members = result.members;
    passcodeSet = hasPasscode;
    invites = waiting;
    render();
    // Settings then still says who shares the household, and whether it has a passcode, when offline.
    await db.put(`household:${context.accountId}:${context.id}`, { members, passcodeSet });
  } catch (error) {
    if (current()) throw error;
  }
}
// A saved device key is non-extractable. Ask for the unlock secret again and
// verify it against the key for this exact household. Keep key text in the
// current dialog only, never on a global that can survive a household switch.
function secretCode(text) {
  return `<code class="key" tabindex="0">${esc(text)}</code><button type="button" class="quiet-button" data-action="copy-code">Copy to clipboard</button><p class="help" data-copy-status role="status"></p>`;
}
async function copyCode(button) {
  const code = sheet.querySelector('.key'),
    status = sheet.querySelector('[data-copy-status]');
  if (!code || !status) return;
  try {
    await navigator.clipboard.writeText(code.textContent);
    if (button.isConnected && sheet.open)
      status.textContent = 'Copied. Keep it private and clear your clipboard after saving it.';
  } catch {
    if (!button.isConnected || !sheet.open) return;
    const range = document.createRange();
    range.selectNodeContents(code);
    const selection = window.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    status.textContent = 'The code is selected. Use Copy on your device.';
  }
}
function verifySecret(intent) {
  if (transitioning || !state || !key) throw Error('Unlock a household first.');
  const context = captureDocument(),
    remove = intent === 'remove',
    show = intent === 'show',
    path = `/budgets/${context.id}/passcode`;
  const prompt = remove ? 'Recovery key' : show ? 'Current passcode' : 'Current passcode or recovery key';
  const help = remove
    ? 'New devices will need your recovery key. Enter your saved key to confirm you can still unlock the household.'
    : show
      ? 'Enter the household passcode to reveal the emergency recovery key on this device.'
      : 'Enter the current household passcode or your saved recovery key before choosing a new passcode.';
  modal(
    remove ? 'Remove household passcode' : show ? 'Show recovery key' : 'Confirm household access',
    `<form><p class="lead">${help}</p><label>${prompt}<input name="current" type="password" required autocomplete="off" spellcheck="false"></label>${footer(remove ? 'Remove passcode' : show ? 'Reveal key' : 'Continue')}</form>`,
    async (data, form) => {
      const current = () => context.current() && sheet.open && form.isConnected;
      let slot;
      try {
        slot = (await api(path)).slot;
      } catch (e) {
        if (e.status !== 404) throw e;
      }
      if (!current()) return;
      const typed = data.get('current').trim();
      let text = typed;
      if (!remove && (show || !/^BC1-[A-Za-z0-9_-]{43}$/.test(typed))) {
        if (!slot) throw Error('This household has no passcode. Use its saved recovery key.');
        text = engine({ action: 'passcode_unwrap', slot, passcode: typed, budgetId: context.id }).recoveryKey;
      }
      const candidate = await importRecoveryKey(text);
      const proof = await sealSnapshot({ id: context.id }, context.key, context.id, 1);
      await openSnapshot(proof, candidate, context.id, 1);
      if (!current()) return;
      if (show) {
        modal(
          'Household recovery key',
          `<p class="lead">Save this key in a password manager. It unlocks this household even if the passcode changes.</p>${secretCode(text)}`
        );
      } else if (remove) {
        if (slot) await api(path, { expectedSlot: slot }, 'DELETE');
        if (!current()) return;
        passcodeSet = false;
        sheet.close();
        render();
        notify('Household passcode removed. Keep the recovery key safe.');
      } else choosePasscode(context, text, slot);
    }
  );
}
function choosePasscode(context, text, expectedSlot) {
  modal(
    'Set household passcode',
    `<form><p class="lead">Every member uses this passcode on new devices. The recovery key keeps working.</p><label>Household passcode<input name="passcode" type="password" required autocomplete="new-password" minlength="8" maxlength="1024"><small>Use three or more unrelated words.</small></label><label>Confirm passcode<input name="confirm" type="password" required autocomplete="new-password" minlength="8" maxlength="1024"></label>${footer('Save passcode')}</form>`,
    async (data, form) => {
      if (!context.current()) return;
      const passcode = data.get('passcode').trim();
      if (passcode.length < 8) throw Error('Use at least 8 characters.');
      if (passcode !== data.get('confirm').trim()) throw Error('The two passcodes do not match.');
      const slot = engine({
        action: 'passcode_wrap',
        recoveryKey: text,
        passcode,
        budgetId: context.id
      }).slot;
      await api(
        `/budgets/${context.id}/passcode`,
        { slot, ...(expectedSlot ? { expectedSlot } : { onlyIfAbsent: true }) },
        'PUT'
      );
      if (!context.current() || !form.isConnected || !sheet.open) return;
      passcodeSet = true;
      sheet.close();
      render();
      notify('Household passcode saved. Members can use it on new devices.');
    }
  );
}
async function signOut() {
  if (state?.value.pending.length || state?.value.conflict) {
    modal(
      'Pending work stays on this device',
      `<p class="lead">Your local changes have not reached the household. Export an encrypted backup before signing out if you need a separate recoverable copy.</p>${isOffline() ? '<p class="warning-box" role="status">Signing out needs a connection. Your work stays saved on this phone.</p>' : ''}<p class="form-error" role="alert"></p><div class="stack">${button('Export pending work', 'backup', 'primary wide')}${button('Sign out & keep local work', 'confirm-logout', 'secondary wide')}</div>`
    );
    return;
  }
  await finishSignOut();
}
async function finishSignOut() {
  const epoch = ++contextEpoch,
    accountId = user.id;
  transitioning = true;
  transitionScreen();
  try {
    if (navigator.onLine === false) throw new OfflineError();
    // Clear the offline sign-in before ending the session. A failed storage
    // transaction must not leave a false "signed out" state on the next launch.
    await db.remove('last-user');
    if (!activeContext(epoch, accountId)) return;
    try {
      await api('/logout', {});
    } catch (error) {
      if (error.status !== 401) {
        if (activeContext(epoch, accountId)) await db.put('last-user', user);
        throw error;
      }
    }
    if (!activeContext(epoch, accountId)) return;
    user = null;
    clearHousehold();
    budgets = [];
    authMode = 'login';
    authError = '';
    page = 'today';
    sheet.close();
    sheet.replaceChildren();
  } finally {
    if (contextEpoch === epoch) {
      transitioning = false;
      render();
    }
  }
}
const pages = ['today', 'calendar', 'activity', 'settings'];
// Each tab is a step the phone's Back button can undo, instead of leaving the app.
function go(next) {
  if (page !== next) window.history.pushState({ page: next }, '');
  page = next;
  render();
}
async function loadPage() {
  if (isOffline()) return;
  if (page === 'activity') await loadActivity();
  if (page === 'settings') await loadMembers();
}
window.addEventListener('popstate', (event) => {
  if (!state || transitioning) return;
  if (sheet.open && !sheet.dirtyDraft?.()) sheet.close();
  page = pages.includes(event.state?.page) ? event.state.page : 'today';
  render();
  loadPage().catch(fail);
});
const actions = {
  unlock: () => requestKey(budget?.id || budgets[0].id),
  'auth-login': () => {
    authMode = 'login';
    authError = '';
    authView();
  },
  'auth-join': () => {
    authMode = 'join';
    authError = '';
    authView();
  },
  'auth-setup': () => {
    authMode = 'setup';
    authError = '';
    authView();
  },
  today: () => go('today'),
  calendar: () => go('calendar'),
  activity: () => {
    go('activity');
    return loadPage();
  },
  settings: () => {
    go('settings');
    return loadPage();
  },
  add: () => editEntry(null, page === 'calendar' ? selectedDate || today() : today()),
  'forecast-day': (element) => {
    selectedDate = Number(element.dataset.date);
    go('calendar');
    document.querySelector('#selected-day')?.focus();
  },
  'month-step': (element) => {
    selectedDate = Number(element.dataset.date.slice(0, 6) + '01');
    render();
    document
      .querySelector('.month-actions [aria-label="' + element.getAttribute('aria-label') + '"]')
      ?.focus();
  },
  'calendar-now': () => chooseDay(today(), true),
  'balance-today': balanceDialog,
  'more-entries': () => {
    const next = agendaLimit;
    agendaLimit += 12;
    render();
    root.querySelectorAll('[data-action=entry]')[next]?.focus();
  },
  day: (element) => chooseDay(Number(element.dataset.date)),
  entry: (element) => entryDetails(element.dataset.id, Number(element.dataset.date)),
  edit: (element) => editEntry(element.dataset.id, Number(element.dataset.date)),
  delete: (element) => deleteEntry(element.dataset.id, Number(element.dataset.date)),
  move: (element) => moveEntry(element.dataset.id, Number(element.dataset.date)),
  paid: async (element) => {
    const date = Number(element.dataset.date),
      id = element.dataset.id,
      t = forecast(date, date).days[0].transactions.find((t) => t.id === id);
    await applyCommand(
      {
        type: 'transaction',
        id,
        date,
        amount: t.amount,
        note: t.note || '',
        flag: t.flag === ';' ? '^' : ';',
        scope: 'one'
      },
      t.flag === ';' ? 'Entry marked unpaid' : 'Entry marked paid'
    );
  },
  undo: (element) => undoEdit(element.dataset.id),
  balance: balanceDialog,
  'remove-balance': async (element) => {
    const date = Number(element.dataset.date);
    if (
      confirm(`Remove the balance set for ${dateLabel(date)}? Later days go back to the calculated figures.`)
    )
      await applyCommand({ type: 'balance', date, amount: null }, 'Balance removed');
  },
  'day-note': dayNote,
  create: createBudget,
  join: joinBudget,
  sync: async () => {
    if (navigator.onLine) {
      syncAsked = true;
      refreshStatus();
      try {
        // An automatic check may be running. Wait for it, or this tap would do nothing.
        for (let waited = 0; syncBusy && syncBusy === state && waited < 30000; waited += 100)
          await new Promise((resolve) => setTimeout(resolve, 100));
        await synchronize();
      } finally {
        syncAsked = false;
        refreshStatus();
      }
    } else notify('You are offline. Your changes will sync when you reconnect.');
  },
  backup,
  restore: restoreDialog,
  invite: invitation,
  logout: signOut,
  'confirm-logout': async () => {
    try {
      await finishSignOut();
    } catch (e) {
      const shown = sheet.open && sheet.querySelector('.form-error');
      if (!(e instanceof OfflineError) || !shown) throw e;
      shown.textContent = e.message;
    }
  },
  'refresh-activity': loadActivity,
  'refresh-members': loadMembers,
  'history-review': (element) => reviewHistory(Number(element.dataset.revision)),
  passcode: () => verifySecret('change'),
  'passcode-remove': () => verifySecret('remove'),
  'show-key': () => verifySecret('show'),
  'copy-code': copyCode,
  'export-bgt': exportBudget,
  'review-conflict': reviewConflict,
  reapply: () => reapplyConflict(),
  'reapply-rest': () => reapplyConflict(true),
  'keep-local': async () => {
    if (!confirm('Replace what the service holds with this phone’s version, for everyone?')) return;
    await state.keepLocal();
    sheet.close();
    render();
    void synchronize();
  },
  abandon: () => {
    const context = captureDocument(),
      count = context.state.value.pending.length;
    modal(
      'Discard unsent changes?',
      `<form><p class="lead">${count === 1 ? 'One change' : `${count} changes`} made on this phone will be removed, and the budget goes back to the last version shared with the household.</p>${button('Export encrypted backup first', 'backup', 'secondary wide', 'type="button"')}${footer('Discard unsent changes')}</form>`,
      async () => {
        await context.state.abandon();
        if (!context.current()) return;
        syncError = '';
        syncRetryAt = 0;
        sheet.close();
        render();
        notify('Unsent changes discarded.');
        void synchronize();
      }
    );
  },
  'export-left': async (element) => {
    const { id } = element.dataset,
      name = `${user.id}:${id}`,
      saved = await db.get(`state:${name}`);
    await download(`budget-${id}-unsent.json`, await makeBackup(saved, await db.get(`key:${name}`), id));
    notify('Encrypted backup exported. Keep the household’s recovery key with it.');
  },
  'remove-left': async (element) => {
    const { id } = element.dataset,
      name = `${user.id}:${id}`;
    if (!confirm('Remove this unsent work from the phone? Export it first if you may need it.')) return;
    await db.remove(`state:${name}`);
    leftBehind = leftBehind.filter((left) => left.id !== id);
    render();
  },
  password: () =>
    modal(
      'Change password',
      `<form><p class="lead">This is the password for ${esc(user.username)}, not the household passcode. Your other devices will need to sign in again.</p><label>Current password<input type="password" name="current" required maxlength="256" autocomplete="current-password"></label><label>New password<input type="password" name="password" required minlength="12" maxlength="256" autocomplete="new-password"><small>At least 12 characters.</small></label><label>Confirm new password<input type="password" name="confirm" required maxlength="256" autocomplete="new-password"></label>${footer('Change password')}</form>`,
      async (data) => {
        if (data.get('password') !== data.get('confirm')) throw Error('The two new passwords do not match.');
        try {
          await api('/password', { current: data.get('current'), password: data.get('password') });
        } catch (error) {
          if (error.status !== 404) throw error;
          throw Error('This service must be updated before passwords can be changed here.');
        }
        sheet.close();
        notify('Password changed. Other devices were signed out.');
      }
    ),
  'retry-create': loadHousehold,
  'abandon-create': async () => {
    await db.remove(`create-pending:${user.id}`);
    sheet.close();
    notify('The unfinished household was dropped.');
  },
  discard: async () => {
    if (
      !confirm(
        'Discard your pending local edits and use the current household version? Export a backup first if you need to keep them.'
      )
    )
      return;
    await state.discard();
    sheet.close();
    render();
    void synchronize();
  },
  revoke: async (element) => {
    if (
      confirm(
        'Revoke this member’s access? Their next server request will be rejected. Previously downloaded information remains on their device.'
      )
    ) {
      await api(`/budgets/${budget.id}/members/${encodeURIComponent(element.dataset.id)}`, {}, 'DELETE');
      await loadMembers();
    }
  },
  'cancel-invite': async (element) => {
    await api(`/budgets/${budget.id}/invites/${encodeURIComponent(element.dataset.id)}`, {}, 'DELETE');
    invites = invites.filter((i) => i.id !== element.dataset.id);
    if (sheet.open) sheet.close();
    render();
    notify('Invitation cancelled.');
  },
  reauth: () =>
    modal(
      'Sign in again',
      `<form><p class="lead">Renew the session for ${esc(user.username)}. Your pending edits stay on this device.</p><label>Password<input type="password" name="password" required minlength="12" autocomplete="current-password"></label>${footer('Sign in & retry sync')}</form>`,
      async (data) => {
        const account = user;
        const result = await api('/login', { username: account.username, password: data.get('password') });
        checkedAccount(result.user, account.username, account.id);
        if (user !== account) return;
        sheet.close();
        syncError = '';
        signInNeeded = false;
        syncRetryAt = 0;
        if (!state) {
          await loadHousehold();
          return;
        }
        render();
        await synchronize();
        if (page === 'settings') await loadMembers();
        if (page === 'activity') await loadActivity();
      }
    ),
  install: async () => {
    await installPrompt.prompt();
    installPrompt = null;
    render();
  }
};
document.addEventListener('keydown', (event) => {
  const tab = event.target.closest('[role=tab]');
  if (!tab || !['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) return;
  const tabs = Array.from(tab.parentElement.querySelectorAll('[role=tab]'));
  const next = {
    Home: 0,
    End: tabs.length - 1,
    ArrowLeft: (tabs.indexOf(tab) + tabs.length - 1) % tabs.length,
    ArrowRight: (tabs.indexOf(tab) + 1) % tabs.length
  }[event.key];
  event.preventDefault();
  tabs[next].click();
  root.querySelector('[role=tab][aria-selected=true]')?.focus();
});
document.addEventListener('click', async (event) => {
  const element = event.target.closest('[data-action]');
  if (!element) return;
  const action = actions[element.dataset.action];
  if (!action) return;
  if (root.contains(element)) actionTrigger = element;
  element.disabled = true;
  actionsRunning++;
  showUpdate();
  try {
    await action(element);
  } catch (e) {
    fail(e);
  } finally {
    element.disabled = false;
    actionsRunning--;
    showUpdate();
  }
});
window.addEventListener('beforeinstallprompt', (event) => {
  event.preventDefault();
  installPrompt = event;
  if (page === 'settings') render();
});
function refreshToday() {
  const now = today();
  if (writerLease && !transitioning && state && budget && !sheet.open && lastRenderedToday !== now) {
    // Someone looking at today stays on today after midnight.
    if (selectedDate === lastRenderedToday) selectedDate = now;
    render();
  }
}
function tick() {
  if (document.visibilityState === 'visible') {
    refreshToday();
    if (Date.now() >= syncRetryAt) void synchronize();
    refreshStatus();
    showUpdate();
    checkForUpdate();
  }
}
window.addEventListener('online', () => {
  syncRetryAt = 0;
  refreshToday();
  refreshStatus();
  if (user && !state && !transitioning && !sheet.open) loadHousehold().catch(fail);
  else void synchronize();
});
window.addEventListener('offline', () => {
  if (!root.querySelector('#auth-form')) render();
});
document.addEventListener('visibilitychange', () => {
  syncRetryAt = 0;
  // A tab paused by another one takes over once that one has been closed.
  if (!writerLease && writerPaused && document.visibilityState === 'visible') void startWithWriterLock();
  tick();
});
sheet.addEventListener('close', () => {
  if (sheet.open) return;
  // Remove secrets, event handlers and form values when the dialog closes.
  sheet.oncancel = null;
  sheet.dirtyDraft = null;
  sheet.replaceChildren();
  const target = dialogTrigger?.isConnected ? dialogTrigger : replacementFor(dialogTrigger);
  (target || root.querySelector('[aria-current=page]'))?.focus({ preventScroll: true });
  dialogTrigger = null;
  refreshToday();
  showUpdate();
  if (syncWaiting) {
    syncWaiting = false;
    syncRetryAt = 0;
    void synchronize();
  }
});
window.addEventListener('beforeunload', (event) => {
  if (state?.value.pending.length || (sheet.open && sheet.dirtyDraft?.())) {
    event.preventDefault();
    event.returnValue = '';
  }
});
setInterval(tick, 4000);
async function boot() {
  try {
    db = await openStorage();
    const deferred = await db.protectExisting();
    engine = await loadEngine();
    if (deferred)
      notify('Some older local edits could not be encrypted yet. Unlock their households to retry.');
    try {
      user = checkedAccount((await api('/me')).user);
      await db.put('last-user', user);
    } catch (e) {
      if (isUnavailable(e)) {
        const cached = await db.get('last-user');
        user = cached ? checkedAccount(cached) : null;
        if (!user && !(e instanceof OfflineError)) throw e;
      } else if (e instanceof ApiError && e.status === 401) {
        user = null;
        await db.remove('last-user');
      } else throw e;
    }
    if (user) await loadHousehold();
    else render();
    if ('serviceWorker' in navigator)
      navigator.serviceWorker
        .register('./sw.js')
        .then(watchWorker)
        .catch(() => notify('Offline installation is unavailable until all app assets are downloaded.'));
  } catch (e) {
    root.innerHTML = `<main class="auth-shell"><h1>Unable to open Budget Calendar.</h1><p class="lead">${esc(e.message)}</p><p class="help">Your stored budget has not been changed. Reconnect and reload to download the app and calculation engine.</p><button class="primary" id="reload">Reload app</button></main>`;
    document.querySelector('#reload').onclick = () => location.reload();
  }
}
let writerLease,
  writerPaused = false,
  writerStarting = false;
async function startWithWriterLock() {
  if (writerLease || writerStarting) return;
  writerStarting = true;
  try {
    writerLease = await claimWriterLock();
    writerPaused = !writerLease;
    if (writerPaused) {
      root.innerHTML =
        '<main class="auth-shell"><h1>Budget Calendar is open in another tab.</h1><p class="lead">This tab is paused to protect pending changes saved by the active tab. Close the other Budget Calendar tab before continuing here.</p><button class="primary" id="retry-lock">Retry opening this tab</button></main>';
      document.querySelector('#retry-lock').onclick = startWithWriterLock;
      return;
    }
    window.addEventListener('pageshow', (event) => {
      if (event.persisted) location.reload();
    });
    await boot();
  } catch (error) {
    root.innerHTML = `<main class="auth-shell"><h1>This browser cannot safely open the budget.</h1><p class="lead">${esc(error.message)}</p><p class="help">No budget cache has been opened or changed. Open this address in a browser with Web Locks support.</p></main>`;
  } finally {
    writerStarting = false;
  }
}
void startWithWriterLock();
