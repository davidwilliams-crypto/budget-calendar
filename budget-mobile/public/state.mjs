// A disabled payment never moves the balance, so it is not coming up either.
export const upcomingEntries = (forecast) =>
  forecast.days.flatMap((d) => d.transactions.filter((t) => !t.disabled).map((t) => ({ t, date: d.date })));
// Undo keeps what each saved edit changed, one entry, balance or day note at a time. It never
// rewinds anything: an undo is a new pending edit, and it is refused once the entry no longer
// matches what the edit left behind, because someone else's newer change wins.
const undoLimit = 5;
const unchanged = Symbol('unchanged');
export const undoMessages = {
  conflict: 'Review the two versions before undoing an edit.',
  gone: 'That edit can no longer be undone.',
  undone: 'That edit is already undone.',
  newer: 'You changed this entry again afterwards. Undo that newer edit first.',
  changed: 'This entry has changed since that edit, so it was left as it is.',
  failed: 'That edit could not be undone, so nothing was changed.'
};
const canonical = (value) =>
  JSON.stringify(value, (_, v) =>
    v && typeof v === 'object' && !Array.isArray(v)
      ? Object.fromEntries(Object.entries(v).sort(([a], [b]) => (a < b ? -1 : 1)))
      : v
  );
// Each device numbers its own payments, so the stable record id is the identity to compare.
const bare = (value) =>
  value && typeof value === 'object' && !Array.isArray(value) ? { ...value, id: 0 } : value;
const same = (a, b) => canonical(bare(a)) === canonical(bare(b));
function slots(snapshot) {
  const map = new Map(),
    group = (kind, list) => {
      for (const item of list || []) {
        const key = `${kind}:${item.date}`;
        if (!map.has(key)) map.set(key, { kind, ref: item.date, value: [] });
        map.get(key).value.push(item);
      }
    };
  for (const r of snapshot.payments)
    map.set(`payment:${r.id}`, { kind: 'payment', ref: r.id, value: r.payment });
  group('balance', snapshot.adjustments?.opt);
  group('note', snapshot.adjustments?.note);
  return map;
}
// Compare user-visible data by stable identity. Device-local numbers and
// snapshot bookkeeping are not edits. Group dated metadata independently.
function reviewSlots(snapshot) {
  const map = slots(snapshot);
  for (const name of ['name', 'timeZone', 'notes']) {
    if (snapshot[name] !== undefined) map.set(name, { kind: name, ref: null, value: snapshot[name] });
  }
  for (const kind of ['flag', 'hilighting']) {
    for (const item of snapshot.adjustments?.[kind] || []) {
      const key = kind + ':' + item.date;
      if (!map.has(key)) map.set(key, { kind, ref: item.date, value: [] });
      map.get(key).value.push(item);
    }
  }
  return map;
}

export function compareSnapshots(base, candidate, other) {
  const before = reviewSlots(base),
    after = reviewSlots(candidate),
    peer = other && reviewSlots(other);
  const changes = [];
  for (const key of new Set([...before.keys(), ...after.keys()])) {
    const left = before.get(key)?.value ?? null,
      right = after.get(key)?.value ?? null;
    if (same(left, right)) continue;
    const { kind, ref } = after.get(key) || before.get(key);
    const partner = peer?.get(key)?.value ?? null;
    const overlap = !!peer && !same(left, partner) && !same(right, partner);
    changes.push({ kind, ref, before: left, after: right, overlap });
  }
  // Put the decisions that could replace another member's edits first.
  return changes.sort((a, b) => Number(b.overlap) - Number(a.overlap));
}

function outsideSlots({ payments, tombstones, nextId, adjustments, ...rest }) {
  const { opt, note, ...other } = adjustments || {};
  return { ...rest, other };
}
// Null means the edit reached something an undo cannot express, so none is offered.
function changesBetween(before, after) {
  if (!same(outsideSlots(before), outsideSlots(after))) return null;
  const a = slots(before),
    b = slots(after);
  return [...new Set([...a.keys(), ...b.keys()])]
    .filter((key) => !same(a.get(key)?.value, b.get(key)?.value))
    .map((key) => ({
      key,
      kind: (a.get(key) || b.get(key)).kind,
      ref: (a.get(key) || b.get(key)).ref,
      before: a.get(key)?.value ?? null,
      after: b.get(key)?.value ?? null
    }));
}
function matches(snapshot, expected) {
  const now = slots(snapshot);
  return expected.every((c) => same(now.get(c.key)?.value ?? null, c.after));
}
function restored(snapshot, changes) {
  const now = slots(snapshot);
  return changes.every((c) =>
    c.before === null
      ? !now.has(c.key)
      : c.after === null && c.kind === 'payment'
        ? snapshot.payments.some((r) => same(r.payment, c.before))
        : same(now.get(c.key)?.value, c.before)
  );
}
// Removals come first so a name freed by the undo is free before anything takes it back. A deleted
// record returns as a new one, because a deleted identity is never revived.
function undoCommands(changes) {
  const payments = changes.filter((c) => c.kind === 'payment'),
    last = (c) => c.before?.at(-1) ?? null;
  return [
    ...payments.filter((c) => c.before === null).map((c) => ({ type: 'delete', id: c.ref })),
    ...payments
      .filter((c) => c.before && c.after)
      .map((c) => ({ type: 'put_payment', id: c.ref, payment: c.before })),
    ...payments.filter((c) => c.after === null).map((c) => ({ type: 'put_payment', payment: c.before })),
    ...changes
      .filter((c) => c.kind === 'balance')
      .map((c) => ({ type: 'balance', date: c.ref, amount: last(c)?.amount ?? null })),
    ...changes
      .filter((c) => c.kind === 'note')
      .map((c) => ({ type: 'day_note', date: c.ref, note: last(c)?.note ?? null }))
  ];
}
export function undoStatus(value, id) {
  const list = value.undo || [],
    at = list.findIndex((r) => r.id === id);
  if (at < 0) return 'gone';
  const record = list[at];
  if (record.undone) return 'undone';
  if (
    list
      .slice(0, at)
      .some((r) => !r.undone && r.changes.some((c) => record.changes.some((d) => d.key === c.key)))
  )
    return 'newer';
  return matches(value.working, record.changes) ? 'ready' : 'changed';
}
function dropPending(s) {
  const commands = s.pending.flatMap((p) => p.commands),
    dropped = new Set(commands.map((c) => c.operationId)),
    freed = new Set(commands.map((c) => c.undo?.id));
  s.undo = s.undo.filter((r) => !dropped.has(r.id));
  for (const r of s.undo) if (freed.has(r.id)) r.undone = false;
  s.pending = [];
}
// All observable state changes follow a completed durable write.
export class SyncState {
  constructor(input, save) {
    this.save = save;
    this.value = input.working
      ? structuredClone(input)
      : {
          revision: input.revision,
          baseline: input.snapshot,
          working: input.snapshot,
          pending: [],
          conflict: null,
          updatedAt: input.updatedAt
        };
    this.value.undo ??= [];
    this.tail = Promise.resolve();
  }
  transaction(update) {
    const task = this.tail.then(async () => {
      const next = structuredClone(this.value);
      const result = await update(next);
      if (result?.[unchanged]) return result.value;
      await this.save(next);
      this.value = next;
      return result;
    });
    this.tail = task.catch(() => {});
    return task;
  }
  edit(snapshot, command, summary, operationId = crypto.randomUUID()) {
    return this.mutate(() => snapshot, command, summary, operationId);
  }
  mutate(apply, command, summary, operationId = crypto.randomUUID(), { undoable = false } = {}) {
    return this.transaction(async (s) => {
      if (s.conflict) throw Error('Review the conflicting version before editing.');
      const before = s.working,
        snapshot = await apply(before),
        changes = undoable ? changesBetween(before, snapshot) : null;
      s.pending.push({
        operationId,
        snapshot: structuredClone(snapshot),
        commands: [structuredClone(command)],
        summary,
        request: null
      });
      s.working = structuredClone(snapshot);
      if (changes?.length) {
        s.undo = [
          { id: operationId, summary, at: new Date().toISOString(), changes, undone: false },
          ...s.undo
        ].slice(0, undoLimit);
        return true;
      }
      return false;
    });
  }
  undo(id, apply, operationId = crypto.randomUUID()) {
    return this.transaction(async (s) => {
      if (s.conflict) return { ok: false, message: undoMessages.conflict };
      const status = undoStatus(s, id);
      if (status !== 'ready') return { ok: false, message: undoMessages[status] };
      const record = s.undo.find((r) => r.id === id),
        summary = `Undo: ${record.summary}`.slice(0, 200),
        guard = { id, summary, expected: record.changes.map(({ key, after }) => ({ key, after })) },
        commands = undoCommands(record.changes).map((command, n) => ({
          command,
          operationId: `${operationId}.${n + 1}`,
          undo: guard
        }));
      let snapshot = s.working;
      try {
        for (const entry of commands) snapshot = await apply(snapshot, entry);
        if (!restored(snapshot, record.changes)) throw Error('The earlier values did not come back.');
      } catch {
        return { ok: false, message: undoMessages.failed };
      }
      s.pending.push({ operationId, snapshot: structuredClone(snapshot), commands, summary, request: null });
      s.working = structuredClone(snapshot);
      record.undone = true;
      return { ok: true };
    });
  }
  prepare(seal) {
    return this.transaction(async (s) => {
      if (s.conflict || !s.pending.length) return { [unchanged]: true, value: null };
      const first = s.pending[0];
      if (first.request) return { [unchanged]: true, value: structuredClone(first.request) };
      first.request = {
        operationId: first.operationId,
        expectedRevision: s.revision,
        // Which contents this edit was made on, as a restored server can reuse a revision number.
        ...(s.updatedAt && { expectedUpdatedAt: s.updatedAt }),
        payload: await seal(first.snapshot, s.revision + 1),
        summary: first.summary
      };
      return structuredClone(first.request);
    });
  }
  ack(remote) {
    return this.transaction((s) => {
      if (!s.pending.length) return;
      const expected = s.pending[0];
      if (
        s.conflict ||
        remote.revision !== s.revision + 1 ||
        (remote.operationId !== undefined && remote.operationId !== expected.operationId) ||
        canonical(remote.snapshot) !== canonical(expected.snapshot)
      )
        throw Error('This confirmation does not match the pending edit.');
      const accepted = s.pending.shift();
      s.revision = remote.revision;
      s.baseline = remote.snapshot;
      s.updatedAt = remote.updatedAt;
      s.conflict = null;
      s.working = s.pending.length ? s.pending.at(-1).snapshot : remote.snapshot;
      return accepted.operationId;
    });
  }
  // `known` is the revision this phone held when it asked. A reply behind it, or with other contents under
  // the same number, means the service was restored from a backup: both versions are kept for review.
  receive(remote, known) {
    return this.transaction((s) => {
      const matches =
        remote.revision === s.revision && canonical(remote.snapshot) === canonical(s.baseline);
      if (matches && remote.updatedAt && remote.updatedAt !== s.updatedAt && !s.conflict) {
        s.updatedAt = remote.updatedAt;
        if (s.pending.length) s.pending[0].request = null;
        return;
      }
      if (known === s.revision && !matches && remote.revision <= s.revision) {
        s.conflict = { ...structuredClone(remote), rewound: true };
        return;
      }
      if (remote.revision === s.revision && !matches)
        throw Error(
          'The service returned different contents for this revision. Your local work is unchanged.'
        );
      if (remote.revision <= Math.max(s.revision, s.conflict?.revision || 0)) return { [unchanged]: true };
      if (s.pending.length) {
        s.conflict = structuredClone(remote);
        return;
      }
      s.revision = remote.revision;
      s.baseline = remote.snapshot;
      s.working = remote.snapshot;
      s.updatedAt = remote.updatedAt;
    });
  }
  // Give up the edits that were never accepted, such as one the service refuses, and keep syncing.
  abandon() {
    return this.transaction((s) => {
      if (s.conflict) throw Error('Review the conflicting version first.');
      dropPending(s);
      s.working = s.baseline;
    });
  }
  // After a restored server, put this phone's newer version back for everyone.
  keepLocal(operationId = crypto.randomUUID()) {
    return this.transaction((s) => {
      if (!s.conflict?.rewound) throw Error('No conflict to review.');
      const snapshot = s.working;
      s.revision = s.conflict.revision;
      s.baseline = s.conflict.snapshot;
      s.updatedAt = s.conflict.updatedAt;
      s.conflict = null;
      s.pending = [
        {
          operationId,
          snapshot: structuredClone(snapshot),
          commands: [{ replaceSnapshot: snapshot }],
          summary: 'Newer version restored from a phone',
          request: null
        }
      ];
    });
  }
  discard() {
    return this.transaction((s) => {
      if (!s.conflict) throw Error('No conflict to review.');
      dropPending(s);
      s.revision = s.conflict.revision;
      s.baseline = s.conflict.snapshot;
      s.working = s.conflict.snapshot;
      s.updatedAt = s.conflict.updatedAt;
      s.conflict = null;
    });
  }
  // An edit that no longer applies stops the review with the list of such edits in `failed`. With `skip`
  // they are left out, so one of them cannot hold back all the others.
  reapply(apply, operationId = crypto.randomUUID(), { skip = false } = {}) {
    return this.transaction(async (s) => {
      if (!s.conflict) throw Error('No conflict to review.');
      const previous = s.conflict,
        entries = s.pending.flatMap((p) => p.commands);
      const commands = [],
        checked = new Set(),
        skipped = [],
        failed = [],
        summaries = new Map(s.pending.flatMap((p) => p.commands.map((c) => [c, p.summary]))),
        named = new Map([...s.baseline.payments, ...s.working.payments].map((r) => [r.id, r.payment])),
        rebased = new Map();
      const undoIds = new Set(entries.flatMap((c) => (c.undo ? [c.undo.id] : [])));
      let snapshot = structuredClone(previous.snapshot);
      for (const entry of entries) {
        const guard = entry.undo;
        if (!guard) {
          const before = snapshot;
          try {
            snapshot = await apply(snapshot, entry);
          } catch (error) {
            if (error.fatal) throw error;
            failed.push({
              operationId: entry.operationId,
              summary: summaries.get(entry),
              name: entry.command?.payment?.description ?? named.get(entry.command?.id)?.description ?? '',
              reason: error.message
            });
            continue;
          }
          const edit = s.undo.find((r) => r.id === entry.operationId);
          if (edit || undoIds.has(entry.operationId)) {
            // An undo must restore the version we just edited, including the partner's
            // changes, even when the edit and its undo were both made offline.
            const changes = changesBetween(before, snapshot);
            if (!changes) throw Error('This edit cannot be reapplied safely. Your changes are still here.');
            rebased.set(entry.operationId, changes);
            if (edit) edit.changes = changes;
          }
          commands.push(entry);
          continue;
        }
        if (checked.has(guard.id)) continue;
        checked.add(guard.id);
        const changes = rebased.get(guard.id);
        const expected = changes?.map(({ key, after }) => ({ key, after })) ?? guard.expected;
        if (!matches(snapshot, expected)) {
          skipped.push(guard.summary);
          const edit = s.undo.find((r) => r.id === guard.id);
          if (edit) edit.undone = false;
          continue;
        }
        const inverse = changes
          ? undoCommands(changes).map((command, n) => ({
              command,
              operationId: operationId + '.undo.' + checked.size + '.' + (n + 1),
              undo: { ...guard, expected }
            }))
          : entries.filter((c) => c.undo?.id === guard.id);
        for (const undo of inverse) {
          snapshot = await apply(snapshot, undo);
          commands.push(undo);
        }
        if (changes && !restored(snapshot, changes)) throw Error(undoMessages.failed);
      }
      if (failed.length && !skip)
        throw Object.assign(Error(failed[0].reason), { failed });
      const left = new Set(failed.map((f) => f.operationId));
      s.undo = s.undo.filter((r) => r.changes.length && !left.has(r.id));
      s.revision = previous.revision;
      s.baseline = previous.snapshot;
      s.updatedAt = previous.updatedAt;
      s.working = snapshot;
      s.pending = commands.length
        ? [{ operationId, snapshot, commands, summary: 'Reviewed and reapplied local edits', request: null }]
        : [];
      s.conflict = null;
      return { skipped, failed };
    });
  }
}
