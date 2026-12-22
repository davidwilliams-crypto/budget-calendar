import { fileURLToPath } from 'node:url';
import { createBudgetServer } from './server.mjs';

const port = Number(process.env.PORT ?? '8787');
if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('PORT must be between 1 and 65535');
const host = process.env.BUDGET_HOST ?? '127.0.0.1';
const development = process.env.BUDGET_DEVELOPMENT === '1';
if (development && (process.env.NODE_ENV === 'production' || !['localhost', '127.0.0.1', '::1'].includes(host))) {
  throw new Error('Development mode requires a local loopback listener outside production.');
}
// Limit new SQLite, journal and WAL files to this service user, including on
// a pre-existing Unix volume. Windows relies on the storage directory ACL.
if (process.platform !== 'win32') process.umask(0o077);
const app = createBudgetServer({
  dataDir: process.env.BUDGET_DATA_DIR,
  publicDir: fileURLToPath(new URL('../public/', import.meta.url)),
  setupToken: process.env.BUDGET_SETUP_TOKEN,
  publicOrigin: process.env.BUDGET_PUBLIC_ORIGIN,
  development,
  trustedProxy: process.env.BUDGET_TRUSTED_PROXY ?? 'none',
  renderEnvironment: process.env.RENDER === 'true',
  log: message => process.stderr.write(`${new Date().toISOString()} ${message}\n`),
  ...(process.env.BUDGET_MAX_PAYLOAD_BYTES ? { maxPayloadBytes: Number(process.env.BUDGET_MAX_PAYLOAD_BYTES) } : {}),
});
app.server.listen(port, host, () => process.stdout.write(`Budget private service listening on ${host}:${port}\n`));
for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => { app.close().then(() => process.exit(0)); });
