const test = require('node:test')
const assert = require('node:assert/strict')
const { createHash } = require('node:crypto')
const { Authorization, parseSetup, normalize, exchange } = require('../oauth')
const { Provider } = require('../provider')

const client = '1234567890abcdef1234567890abcdef'
const setup = '/oauth/authorize?client_id=' + client
const config = parseSetup('https://issues.example' + setup)
const token = { onCancellationRequested() { return { dispose() {} } } }
const callback = query => ({ scheme: 'vscode-insiders', authority: 'tangent.tangent-connect', path: '/callback', query })
const pair = { access_token: 'access', refresh_token: 'refresh', scope: 'read', expires_in: 3600 }

test('use only an explicit HTTPS origin or loopback, with no credentials or extra parameters', () => {
    assert.equal(config.origin, 'https://issues.example')
    assert.equal(parseSetup('http://127.0.0.1:8540' + setup).client, client)
    for (const prefix of ['http://other.test', 'https://user@host', 'file://localhost', 'http://localhost.example']) {
        assert.throws(() => parseSetup(prefix + setup))
    }
    for (const extra of ['#fragment', '&secret=x', '&client_id=' + client]) {
        assert.throws(() => parseSetup(config.origin + setup + extra))
    }
    assert.deepEqual(normalize(['write', 'write']), ['read', 'write'])
    assert.throws(() => normalize(['read,admin']))
})

test('Insiders rejects unbound callbacks, binds S256 to the code and consumes state once', async t => {
    const auth = new Authorization('vscode-insiders')
    let params
    const request = t.mock.method(globalThis, 'fetch', async (url, { body, redirect }) => {
        assert.equal(url, config.origin + '/oauth/token')
        assert.equal(redirect, 'error')
        assert.equal(body.get('client_secret'), null)
        assert.equal(body.get('code'), 'right')
        assert.equal(body.get('redirect_uri'), auth.redirect)
        assert.equal(createHash('sha256').update(body.get('code_verifier')).digest('base64url'), params.get('code_challenge'))
        return Response.json(pair)
    })
    await auth.login(config, ['read'], url => {
        params = new URL(url).searchParams
        const state = params.get('state')
        assert.equal(params.get('include_granted_scopes'), 'false')
        assert.equal(params.get('redirect_uri'), 'vscode-insiders://tangent.tangent-connect/callback')
        const wrong = callback('code=wrong&state=' + state)
        auth.handleUri(callback('code=wrong&state=unknown'))
        auth.handleUri({ ...wrong, path: '/elsewhere' })
        auth.handleUri({ ...wrong, authority: 'another.extension' })
        auth.handleUri({ ...wrong, scheme: 'vscode' })
        assert.equal(auth.pending.size, 1)
        auth.handleUri(callback('code=right&state=' + state))
        auth.handleUri(wrong)
        return true
    }, token)
    assert.equal(request.mock.callCount(), 1)
    assert.equal(auth.pending.size, 0)
})

test('denial, cancellation and failure to launch clean up pending requests', async () => {
    const auth = new Authorization('vscode-insiders')
    await assert.rejects(auth.login(config, ['read'], () => false, token), /open/)
    await assert.rejects(auth.login(config, ['read'], () => true, { isCancellationRequested: true }), /canceled/)
    await assert.rejects(auth.login(config, ['read'], url => {
        auth.handleUri(callback('error=access_denied&state=' + new URL(url).searchParams.get('state')))
        return true
    }, token), /declined/)
    assert.equal(auth.pending.size, 0)
})

test('reject and revoke a broader token from an older server', async t => {
    const request = t.mock.method(globalThis, 'fetch', async () => Response.json({ ...pair, scope: 'read write' }))
    await assert.rejects(exchange(config, ['read'], {}), /permissions/)
    assert.equal(request.mock.calls[1].arguments[0], config.origin + '/oauth/revoke')
})

test('restored sessions isolate accounts and scopes, serialize rotation and fail closed on revocation', async t => {
    const row = { config, account: { id: 'a' }, scopes: ['read'], id: 'one', expires: 0, refreshToken: 'old' }
    const store = new Map([['tangent.sessions.v1', JSON.stringify([row])]])
    store.store = store.set
    const events = []
    const provider = new Provider(store, { fire: e => events.push(e) })
    const request = t.mock.method(globalThis, 'fetch', async () => Response.json(pair))
    assert.deepEqual(await provider.getSessions(['write']), [])
    assert.deepEqual(await provider.getSessions(['read'], { account: { id: 'b' } }), [])
    const results = await Promise.all([provider.getSessions(['read']), provider.getSessions()])
    assert.equal(request.mock.callCount(), 1)
    assert.equal(results[0][0].accessToken, pair.access_token)
    assert.equal('refreshToken' in results[1][0], false)
    assert.equal(events[0].changed.length, 1)
    store.set('tangent.sessions.v1', JSON.stringify([row]))
    request.mock.mockImplementation(async () => Response.json({ error: 'server_error' }, { status: 500 }))
    await assert.rejects(provider.getSessions(), /issue/)
    assert.equal(store.size, 1)
    request.mock.mockImplementation(async () => Response.json({ error: 'invalid_grant' }, { status: 400 }))
    assert.deepEqual(await provider.getSessions(), [])
    assert.equal(events[1].removed.length, 1)
    assert.equal(store.size, 0)
})
