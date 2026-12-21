'use strict'
const vscode = require('vscode')
const { Authorization, parseSetup } = require('./oauth')
const { Provider } = require('./provider')

async function prompt(scopes, value) {
    const input = await vscode.window.showInputBox({
        title: 'Sign in to Tangent · ' + scopes.join(', '),
        prompt: 'Paste the setup link from Tangent → Settings → API → OAuth apps. Verify the server address before continuing.',
        placeHolder: 'https://your-server/oauth/authorize?client_id=…',
        value,
        validateInput(text) {
            try { parseSetup(text) } catch { return 'Enter the setup link from your Tangent server.' }
        }
    })
    if (!input) throw new vscode.CancellationError()
    return parseSetup(input)
}

function register(context, getConfig, open) {
    const events = new vscode.EventEmitter()
    const auth = new Authorization(vscode.env.uriScheme)
    const provider = new Provider(context.secrets, events, async (scopes, hint) => {
        const config = await getConfig(scopes, hint)
        const pair = await vscode.window.withProgress({
            location: vscode.ProgressLocation.Notification, cancellable: true,
            title: 'Waiting for authorization on ' + new URL(config.origin).host
        }, (_, token) => auth.login(config, scopes, url => open(url, auth), token))
        return { config, pair }
    }, message => vscode.window.showWarningMessage(message))
    context.subscriptions.push(events, auth, vscode.window.registerUriHandler(auth),
        vscode.authentication.registerAuthenticationProvider('tangent', 'Tangent', provider, { supportsMultipleAccounts: true }),
        vscode.commands.registerCommand('tangent.signIn', async () => {
            const session = await provider.createSession(['read'])
            void vscode.window.showInformationMessage('Signed in to Tangent as ' + session.account.label)
        }))
    return provider
}

function activate(context) {
    register(context, prompt, url => vscode.env.openExternal(vscode.Uri.parse(url)))
}

module.exports = { activate, register }
