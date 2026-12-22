export async function loadEngine(url = './budget_engine.wasm') {
  const response = await fetch(url);
  if (!response.ok) throw Error('The calculation engine is unavailable. Reconnect and reload.');
  const { instance } = await WebAssembly.instantiate(await response.arrayBuffer(), {});
  const e = instance.exports;
  const encoder = new TextEncoder(),
    decoder = new TextDecoder();
  return (request) => {
    if (
      (request.action === 'export' && typeof request.password === 'string') ||
      request.action === 'passcode_wrap'
    ) {
      // Raw WASM has no OS imports. Replace untrusted caller entropy on every password export or passcode wrap.
      const entropy = {
        salt: [...crypto.getRandomValues(new Uint8Array(16))],
        nonce: [...crypto.getRandomValues(new Uint8Array(12))]
      };
      request = { ...request, entropy };
    }
    const bytes = encoder.encode(JSON.stringify(request));
    if (bytes.length > 8 * 1024 * 1024) throw Error('Budget exceeds the engine limit.');
    const ptr = e.alloc(bytes.length);
    if (!ptr) throw Error('The engine could not allocate this budget.');
    let result, output;
    try {
      new Uint8Array(e.memory.buffer, ptr, bytes.length).set(bytes);
      e.request(ptr, bytes.length);
      output = new Uint8Array(e.memory.buffer, e.result_ptr(), e.result_len());
      result = JSON.parse(decoder.decode(output));
    } finally {
      // The request may grow WASM memory, so reacquire the input view before wiping it.
      bytes.fill(0);
      new Uint8Array(e.memory.buffer, ptr, bytes.length).fill(0);
      output?.fill(0);
      e.dealloc(ptr, bytes.length);
    }
    if (!result.ok) throw Error(result.error || 'The engine rejected this change.');
    return result.result;
  };
}
// One formatter per time zone: every screen asks for today several times, and building a formatter is slow on a phone.
const zoneFormats = new Map();
export function householdToday(timeZone, now = new Date()) {
  let format = zoneFormats.get(timeZone);
  if (!format) {
    format = new Intl.DateTimeFormat('en-CA', {
      timeZone,
      year: 'numeric',
      month: '2-digit',
      day: '2-digit'
    });
    zoneFormats.set(timeZone, format);
  }
  const parts = format.formatToParts(now);
  const get = (k) => parts.find((p) => p.type === k).value;
  return Number(get('year') + get('month') + get('day'));
}
export function dateInput(value) {
  const s = String(value);
  return `${s.slice(0, 4)}-${s.slice(4, 6)}-${s.slice(6, 8)}`;
}
export function dateNumber(value) {
  return Number(value.replaceAll('-', ''));
}
export function offsetDate(value, days) {
  const d = new Date(`${dateInput(value)}T12:00:00Z`);
  d.setUTCDate(d.getUTCDate() + days);
  return d.getUTCFullYear() * 10000 + (d.getUTCMonth() + 1) * 100 + d.getUTCDate();
}
