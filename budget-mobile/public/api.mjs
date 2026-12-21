export class ApiError extends Error {
  constructor(status, data) {
    super(data?.error?.message || `The service answered with an error (${status}). Try again shortly.`);
    this.status = status;
    this.code = data?.error?.code;
    this.current = data?.current;
  }
}
export class OfflineError extends Error {
  constructor() {
    super('You are offline. Reconnect and try again.');
  }
}
// The service cannot answer right now (offline, overloaded, restarting or behind a failing proxy). Saved work still opens.
export const isUnavailable = (error) =>
  error instanceof OfflineError ||
  (error instanceof ApiError && (error.status === 429 || error.status >= 500));
// False once a request cannot reach the service, even if the phone believes it has a connection. Any reply sets it back.
export const connection = { reachable: true };
export const isOffline = () => navigator.onLine === false || !connection.reachable;
const identity = /^[A-Za-z0-9-]{1,128}$/;
export function checkedAccount(user, requested, expectedId) {
  if (
    !user ||
    typeof user.id !== 'string' ||
    !identity.test(user.id) ||
    typeof user.username !== 'string' ||
    !/^[a-z0-9][a-z0-9._+@-]{2,127}$/i.test(user.username) ||
    (requested !== undefined && user.username.toLowerCase() !== requested.trim().toLowerCase()) ||
    (expectedId !== undefined && user.id !== expectedId)
  ) {
    throw Error('The service did not confirm this account. Sign in again.');
  }
  return { id: user.id, username: user.username };
}
export function checkedBudgets(list) {
  const ids = new Set();
  if (!Array.isArray(list)) throw Error('The household list is unavailable. Try again.');
  for (const budget of list) {
    if (
      !budget ||
      typeof budget.id !== 'string' ||
      !identity.test(budget.id) ||
      ids.has(budget.id) ||
      typeof budget.name !== 'string' ||
      !budget.name.trim() ||
      !['editor', 'owner'].includes(budget.role) ||
      !Number.isSafeInteger(budget.revision) ||
      budget.revision < 1
    ) {
      throw Error('The service returned an invalid household list. Your saved work is unchanged.');
    }
    ids.add(budget.id);
  }
  return list;
}
export async function api(path, body, method = body === undefined ? 'GET' : 'POST', account) {
  if (navigator.onLine === false) throw new OfflineError();
  const signal = AbortSignal.timeout(30000);
  const headers = body === undefined ? {} : { 'Content-Type': 'application/json' };
  // An existing browser cookie can change while a tab is open. Do not authorize
  // work from the displayed household under a different member's session.
  if (account && path !== '/login' && path !== '/setup') headers['X-Budget-Account'] = account;
  let response;
  try {
    response = await fetch(`/api${path}`, {
      method,
      signal,
      mode: 'same-origin',
      redirect: 'error',
      credentials: 'same-origin',
      cache: 'no-store',
      headers,
      body: body === undefined ? undefined : JSON.stringify(body)
    });
  } catch {
    connection.reachable = false;
    throw new OfflineError();
  }
  connection.reachable = true;
  let data;
  try {
    const limit = 12 * 1024 * 1024,
      reader = response.body.getReader(),
      decoder = new TextDecoder('utf-8', { fatal: true });
    let size = 0,
      text = '';
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > limit) {
        await reader.cancel();
        throw Error('Response exceeds service limit');
      }
      text += decoder.decode(value, { stream: true });
    }
    data = JSON.parse(text + decoder.decode());
  } catch {
    if (signal.aborted) {
      connection.reachable = false;
      throw new OfflineError();
    }
    // An error page from a proxy in front of the service is not JSON; its status still says what happened.
    if (!response.ok) throw new ApiError(response.status);
    throw Error('The service returned an unreadable response. Your pending edits remain on this device.');
  }
  if (!response.ok) throw new ApiError(response.status, data);
  return data;
}
