'use strict'
const { randomUUID } = require('node:crypto')
const { normalize, exchange, viewer, revoke } = require('./oauth')

const key = 'tangent.sessions.v1'
const expose = ({ id, account, scopes, accessToken }) => ({ id, account, scopes, accessToken })
const matches = (a, b) => a.join(' ') === b.join(' ')

class Provider {
    constructor(secrets, events, signIn, warn) {
        this.secrets = secrets
        this.events = events
        this.onDidChangeSessions = events.event
        this.signIn = signIn
        this.warn = warn
        this.tail = Promise.resolve()
    }

    // Rotate a single-use refresh token only once for concurrent consumers.
    serial(action) {
        const result = this.tail.then(action)
        this.tail = result.catch(() => {})
        return result
    }

    async load() {
        return JSON.parse(await this.secrets.get(key) || '[]')
    }

    async commit(rows, kind, item) {
        if (rows.length) await this.secrets.store(key, JSON.stringify(rows))
        else await this.secrets.delete(key)
        this.events.fire({ added: [], changed: [], removed: [], [kind]: [expose(item)] })
    }

    getSessions(requested, options = {}) {
        return this.serial(async () => {
            const scopes = requested && normalize(requested)
            const rows = await this.load()
            const sessions = []
            for (const row of [...rows]) {
                if (scopes && !matches(row.scopes, scopes)) continue
                if (options.account && options.account.id !== row.account.id) continue
                if (row.expires <= Date.now() + 60000) {
                    const pair = await exchange(row.config, row.scopes, {
                        grant_type: 'refresh_token', refresh_token: row.refreshToken
                    })
                    if (!pair) {
                        rows.splice(rows.indexOf(row), 1)
                        await this.commit(rows, 'removed', row)
                        continue
                    }
                    Object.assign(row, pair)
                    await this.commit(rows, 'changed', row)
                }
                sessions.push(expose(row))
            }
            return sessions
        })
    }

    async createSession(requested, options = {}) {
        const scopes = normalize(requested)
        const current = (await this.load()).find(row => !options.account || options.account.id === row.account.id)
        const hint = current && current.config.origin + '/oauth/authorize?client_id=' + current.config.client
        // Don't hold the rotation queue while the person is in their browser.
        const { config, pair } = await this.signIn(scopes, hint)
        try {
            const account = await viewer(config, pair.accessToken)
            if (options.account && options.account.id !== account.id) throw new Error('Sign in with the selected Tangent account.')
            return await this.serial(async () => {
                const rows = await this.load()
                const previous = rows.find(row => row.account.id === account.id && matches(row.scopes, scopes))
                const row = { id: previous?.id || randomUUID(), config, account, scopes, ...pair }
                if (previous) rows.splice(rows.indexOf(previous), 1)
                rows.unshift(row)
                await this.commit(rows, previous ? 'changed' : 'added', row)
                if (previous) await this.retire(previous)
                return expose(row)
            })
        } catch (error) {
            await this.retire({ config, ...pair })
            throw error
        }
    }

    async retire(row) {
        try {
            await revoke(row.config, row.refreshToken)
        } catch {
            this.warn('The local session was removed. Revoke Tangent Connect in Settings → API to end server access.')
        }
    }

    removeSession(id) {
        return this.serial(async () => {
            const rows = await this.load()
            const removed = rows.find(row => row.id === id)
            if (!removed) return
            await this.commit(rows.filter(row => row !== removed), 'removed', removed)
            await this.retire(removed)
        })
    }
}

module.exports = { Provider }
