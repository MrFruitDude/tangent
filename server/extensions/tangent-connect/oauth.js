'use strict'
const { createHash, randomBytes } = require('node:crypto')

// The user pastes this in a native prompt. Workspace files never select the token endpoint.
function parseSetup(value) {
    const url = new URL(value.trim())
    const local = ['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname)
    const client = url.searchParams.get('client_id')
    if ((url.protocol !== 'https:' && !(local && url.protocol === 'http:')) ||
        url.username || url.password || url.hash || url.pathname !== '/oauth/authorize' ||
        url.searchParams.size !== 1 || !/^[a-f0-9]{32}$/.test(client || '')) {
        throw new Error('Invalid Tangent setup link.')
    }
    return { origin: url.origin, client }
}

function normalize(scopes) {
    if (!Array.isArray(scopes) || scopes.some(s => typeof s !== 'string' || !/^[a-z][a-z0-9:_-]*$/.test(s))) {
        throw new Error('Pass each Tangent permission as a separate scope.')
    }
    return [...new Set(['read', ...scopes])].sort()
}

const nonce = () => randomBytes(32).toString('base64url')

class Authorization {
    constructor(scheme) {
        this.scheme = scheme
        this.redirect = scheme + '://tangent.tangent-connect/callback'
        this.pending = new Map()
    }

    handleUri(uri) {
        if (uri.scheme !== this.scheme || uri.authority !== 'tangent.tangent-connect' ||
            uri.path !== '/callback' || uri.fragment) return
        const query = new URLSearchParams(uri.query)
        const state = query.get('state')
        if (query.getAll('state').length !== 1) return
        const finish = this.pending.get(state)
        if (!finish) return
        if (query.has('error') || !query.get('code') || query.getAll('code').length !== 1) {
            finish(new Error('Tangent authorization was declined or failed.'))
        } else {
            finish(null, query.get('code'))
        }
    }

    async login(config, scopes, open, cancellation) {
        const state = nonce()
        const verifier = nonce()
        const url = new URL('/oauth/authorize', config.origin)
        url.search = new URLSearchParams({
            client_id: config.client, redirect_uri: this.redirect, response_type: 'code',
            prompt: 'consent', scope: scopes.join(','), include_granted_scopes: 'false', state,
            code_challenge: createHash('sha256').update(verifier).digest('base64url'),
            code_challenge_method: 'S256'
        })
        const code = await new Promise((resolve, reject) => {
            let subscription
            const finish = (error, code) => {
                if (!this.pending.delete(state)) return
                clearTimeout(timer)
                subscription?.dispose()
                if (error) reject(error)
                else resolve(code)
            }
            const timer = setTimeout(() => finish(new Error('Tangent sign-in timed out.')), 300000)
            this.pending.set(state, finish)
            const cancel = () => finish(new Error('Tangent sign-in canceled.'))
            if (cancellation.isCancellationRequested) return cancel()
            subscription = cancellation.onCancellationRequested(cancel)
            Promise.resolve().then(() => open(url.href)).then(opened => {
                if (!opened) finish(new Error('Could not open the Tangent sign-in page.'))
            }).catch(finish)
        })
        return exchange(config, scopes, {
            grant_type: 'authorization_code', redirect_uri: this.redirect, code, code_verifier: verifier
        })
    }

    dispose() {
        for (const finish of this.pending.values()) finish(new Error('Tangent sign-in stopped.'))
    }
}

async function post(origin, path, body, headers = {}) {
    return fetch(origin + path, { method: 'POST', body, headers, redirect: 'error', signal: AbortSignal.timeout(15000) })
}

async function revoke(config, token) {
    const response = await post(config.origin, '/oauth/revoke', new URLSearchParams({ token }))
    if (!response.ok) throw new Error('Could not revoke the Tangent token.')
}

async function exchange(config, scopes, fields) {
    const response = await post(config.origin, '/oauth/token', new URLSearchParams({ client_id: config.client, ...fields }))
    const body = await response.json()
    if (!response.ok) {
        if (response.status === 400 && ['invalid_grant', 'invalid_client'].includes(body.error) &&
            fields.grant_type === 'refresh_token') return undefined
        throw new Error('Tangent could not issue an access token.')
    }
    const { access_token: accessToken, refresh_token: refreshToken, expires_in: lifetime } = body
    if (!accessToken || !refreshToken || !Number.isFinite(lifetime) || lifetime <= 0 ||
        String(body.scope).split(/[ ,]+/).sort().join(' ') !== scopes.join(' ')) {
        if (accessToken) await revoke(config, accessToken).catch(() => {})
        throw new Error('Unexpected Tangent permissions or credentials. Check the server version.')
    }
    return { accessToken, refreshToken, expires: Date.now() + lifetime * 1000 }
}

async function viewer(config, accessToken) {
    const response = await post(config.origin, '/graphql', JSON.stringify({ query: '{ viewer { id name email } }' }), {
        'Content-Type': 'application/json', Authorization: 'Bearer ' + accessToken
    })
    const user = (await response.json()).data?.viewer
    if (!response.ok || !user?.id) throw new Error('Could not identify the Tangent account.')
    return { id: config.origin + '#' + user.id, label: (user.email || user.name) + ' · ' + new URL(config.origin).host }
}

module.exports = { parseSetup, normalize, Authorization, exchange, revoke, viewer }
