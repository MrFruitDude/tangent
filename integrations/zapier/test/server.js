'use strict';

// A throwaway Tangent server for the test suite: the release binary from ../../server, a new
// demo database in a temp folder, on a free loopback port. Also: OAuth consent as the admin,
// a local receiver standing in for Zapier's hook URL, and HMAC verification of deliveries.

const { spawn } = require('child_process');
const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const net = require('net');
const os = require('os');
const path = require('path');

const ADMIN_TOKEN = 'zapier_test_admin_token';
const BIN = process.env.TANGENT_SERVER_BIN || path.resolve(__dirname, '../../../server/target/release/tangent-server');

const freePort = () =>
  new Promise((resolve, reject) => {
    const s = net.createServer();
    s.unref();
    s.on('error', reject);
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
  });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function start() {
  if (!fs.existsSync(BIN)) throw new Error(`build the server first: cd server && cargo build --release (looked for ${BIN})`);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'tangent-zapier-'));
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(BIN, ['--db', path.join(dir, 'zapier.db'), '--addr', `127.0.0.1:${port}`, '--demo'], {
    env: { ...process.env, TANGENT_TOKEN: ADMIN_TOKEN, TANGENT_PUBLIC_URL: base, TANGENT_ALLOW_PRIVATE_OUTBOUND: '1', TANGENT_FILES_DIR: path.join(dir, 'files') },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let log = '';
  child.stdout.on('data', (d) => (log += d));
  child.stderr.on('data', (d) => (log += d));
  for (let i = 0; i < 150; i++) {
    try {
      const r = await fetch(`${base}/graphql`, { method: 'POST', headers: { authorization: ADMIN_TOKEN, 'content-type': 'application/json' }, body: JSON.stringify({ query: '{ viewer { id } }' }) });
      if (r.ok) break;
    } catch (e) {
      // not listening yet
    }
    await sleep(100);
    if (i === 149) throw new Error(`the server did not start:\n${log}`);
  }
  const stop = () =>
    new Promise((resolve) => {
      child.once('exit', () => {
        fs.rmSync(dir, { recursive: true, force: true });
        resolve();
      });
      child.kill();
    });
  return { base, port, token: ADMIN_TOKEN, stop, log: () => log };
}

// GraphQL as the admin (the person who owns the workspace).
async function adminGql(server, query, variables = {}) {
  const r = await fetch(`${server.base}/graphql`, { method: 'POST', headers: { authorization: server.token, 'content-type': 'application/json' }, body: JSON.stringify({ query, variables }) });
  const body = await r.json();
  if (body.errors) throw new Error(JSON.stringify(body.errors));
  return body.data;
}

// A native write as the admin (what the Mac app does), e.g. posting a project update.
async function adminMutate(server, mutations) {
  const r = await fetch(`${server.base}/api/mutate`, { method: 'POST', headers: { authorization: `Bearer ${server.token}`, 'content-type': 'application/json' }, body: JSON.stringify({ mutations }) });
  if (!r.ok) throw new Error(`mutate: HTTP ${r.status} ${await r.text()}`);
  return r.json();
}

// Register the Zapier OAuth app on this server; returns its client id and secret.
async function registerApp(server, redirect) {
  const r = await fetch(`${server.base}/oauth/apps`, { method: 'POST', headers: { authorization: server.token, 'content-type': 'application/json' }, body: JSON.stringify({ name: 'Zapier', redirectUris: [redirect], public: true }) });
  if (r.status !== 200) throw new Error(`register app: HTTP ${r.status} ${await r.text()}`);
  const d = await r.json();
  return { clientId: d.clientId, clientSecret: d.clientSecret };
}

// The person opens the consent page the authorize URL points at and approves it.
async function consent(authorizeUrl, approverToken) {
  const page = await fetch(authorizeUrl);
  if (page.status !== 200) throw new Error(`consent page: HTTP ${page.status}`);
  const html = await page.text();
  const url = new URL(authorizeUrl);
  const form = new URLSearchParams(url.searchParams);
  form.set('token', approverToken);
  form.set('decision', 'approve');
  const r = await fetch(`${url.origin}/oauth/authorize`, { method: 'POST', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: form.toString(), redirect: 'manual' });
  const location = r.headers.get('location');
  if (!location) throw new Error(`approval did not redirect (HTTP ${r.status})`);
  const back = new URL(location);
  return { code: back.searchParams.get('code'), state: back.searchParams.get('state'), html };
}

// A stand-in for Zapier's per-Zap hook URL: keeps every POST with its headers and raw body.
async function receiver() {
  const got = [];
  const srv = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      got.push({ target: `${base}${req.url}`, headers: req.headers, raw: Buffer.concat(chunks) });
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end('{"status":"success"}');
    });
  });
  await new Promise((r) => srv.listen(0, '127.0.0.1', r));
  const base = `http://127.0.0.1:${srv.address().port}`;
  const url = `${base}/hooks/catch/123/abc`;
  const wait = async (n, ms = 5000) => {
    const end = Date.now() + ms;
    while (got.length < n && Date.now() < end) await sleep(25);
    return got.slice();
  };
  return { url, got, wait, close: () => new Promise((r) => srv.close(r)) };
}

// Check `Linear-Signature` (HMAC-SHA256 hex of the exact body) and the timestamp, then parse.
function verified(delivery, secret) {
  const expected = crypto.createHmac('sha256', secret).update(delivery.raw).digest('hex');
  const sig = delivery.headers['linear-signature'];
  if (!sig || !crypto.timingSafeEqual(Buffer.from(sig), Buffer.from(expected))) throw new Error('signature does not verify');
  const body = JSON.parse(delivery.raw.toString('utf8'));
  if (Math.abs(Date.now() - body.webhookTimestamp) > 60000) throw new Error('stale timestamp');
  return body;
}

module.exports = { start, adminGql, adminMutate, registerApp, consent, receiver, verified, sleep };
