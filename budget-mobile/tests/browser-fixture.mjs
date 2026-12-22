// Exercise the real worker and Secure cookies over HTTPS. Use a fresh, pinned
// certificate for this test browser only. No system trust changes, global TLS
// exceptions, request mocks or network substitutions, even on offline reload.
import { createServer } from 'node:https';
import { createHash, X509Certificate } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { createBudgetServer } from '../server/server.mjs';

function certificate() {
  if (process.platform === 'win32') {
    const pair = execFileSync(
      'powershell',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `
$ErrorActionPreference='Stop'
$key=[System.Security.Cryptography.RSACng]::new(2048)
try {
 $request=[System.Security.Cryptography.X509Certificates.CertificateRequest]::new('CN=127.0.0.1',$key,[System.Security.Cryptography.HashAlgorithmName]::SHA256,[System.Security.Cryptography.RSASignaturePadding]::Pkcs1)
 $san=[System.Security.Cryptography.X509Certificates.SubjectAlternativeNameBuilder]::new()
 $san.AddIpAddress([System.Net.IPAddress]::Loopback)
 $request.CertificateExtensions.Add($san.Build())
 $now=[DateTimeOffset]::UtcNow
 $cert=$request.CreateSelfSigned($now.AddMinutes(-1),$now.AddHours(1))
 try {
  [Convert]::ToBase64String($cert.RawData)
  [Convert]::ToBase64String($cert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Pfx,''))
 } finally {$cert.Dispose()}
} finally {$key.Dispose()}
`
      ],
      { windowsHide: true, encoding: 'ascii' }
    )
      .trim()
      .split(/\r?\n/);
    return {
      cert: Buffer.from(pair[0], 'base64'),
      options: { pfx: Buffer.from(pair[1], 'base64'), passphrase: '' }
    };
  }
  const pem = execFileSync('openssl', [
    'req',
    '-x509',
    '-newkey',
    'ec',
    '-pkeyopt',
    'ec_paramgen_curve:prime256v1',
    '-nodes',
    '-days',
    '1',
    '-keyout',
    '-',
    '-out',
    '-',
    '-subj',
    '/CN=127.0.0.1',
    '-addext',
    'subjectAltName=IP:127.0.0.1'
  ]);
  return { cert: pem, options: { key: pem, cert: pem } };
}

export async function createBrowserService(options, { native = false } = {}) {
  const { cert, options: tls } = certificate();
  const spki = new X509Certificate(cert).publicKey.export({ type: 'spki', format: 'der' });
  const pin = createHash('sha256').update(spki).digest('base64');
  const server = createServer(tls);
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const origin = 'https://127.0.0.1:' + server.address().port;
  let service;
  async function close() {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
    await service?.close();
  }
  try {
    service = createBudgetServer({ ...options, publicOrigin: origin });
    // While an outage is on, API requests get the HTML error page a proxy sends when the service behind it
    // is down. Assets and the native origin keep working.
    let outage = 0;
    server.on('request', (req, res) => {
      if (outage && req.url.startsWith('/api/')) {
        req.resume();
        res.writeHead(outage, { 'Content-Type': 'text/html' }).end('<html>Bad gateway</html>');
      } else service.server.emit('request', req, res);
    });
    // Native integration clients use the same service via its loopback-only
    // development transport. Only the browser is given the temporary TLS pin.
    let nativeOrigin;
    if (native) {
      service.server.listen(0, '127.0.0.1');
      await once(service.server, 'listening');
      nativeOrigin = 'http://127.0.0.1:' + service.server.address().port;
    }
    const launch = (chromium) =>
      chromium.launch({
        headless: true,
        args: ['--ignore-certificate-errors-spki-list=' + pin],
        ...(process.env.BUDGET_CHROME ? { executablePath: process.env.BUDGET_CHROME } : {})
      });
    return { origin, nativeOrigin, launch, close, setOutage: (status) => (outage = status) };
  } catch (error) {
    await close();
    throw error;
  }
}
