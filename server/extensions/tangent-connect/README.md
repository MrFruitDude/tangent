# Tangent Connect

Use VS Code's Accounts menu to manage extension access to a self-hosted Tangent workspace. The provider runs locally on VS Code desktop and Insiders. It has no runtime package dependencies.

## Install

1. In this directory run `npx --yes @vscode/vsce@4.1.1 package --no-dependencies --allow-missing-repository`. Choose **Extensions → Install from VSIX…** and open the resulting file.
2. In Tangent for Mac open **Settings → API → OAuth apps → VS Code**. Confirm the private registration in your browser. Leave the secret in the browser. The editor uses PKCE.
3. Reopen API settings and choose **Copy setup link**. In VS Code run **Tangent: Sign In**, paste the link, check the server and approve read access in your browser. You can also start from an extension requesting a session.

For manual registration use both callbacks below. The setup link is `https://your-server/oauth/authorize?client_id=YOUR_CLIENT_ID`. Use HTTPS except for local development on loopback.

- `vscode://tangent.tangent-connect/callback`
- `vscode-insiders://tangent.tangent-connect/callback`

## For extension authors

Declare `"extensionDependencies": ["tangent.tangent-connect"]` in your extension manifest. Ask for a session for each action. VS Code controls which extensions can access an account.

```js
const session = await vscode.authentication.getSession('tangent', ['read'], { createIfNone: true })
const server = new URL(session.account.id).origin
const response = await fetch(server + '/graphql', {
    method: 'POST', redirect: 'error',
    headers: { Authorization: 'Bearer ' + session.accessToken, 'Content-Type': 'application/json' },
    body: JSON.stringify({
        query: 'query($branch: String!) { issueVcsBranchSearch(branchName: $branch) { identifier url } }',
        variables: { branch: 'tng-1-fix-login-redirect' }
    })
})
```

The account ID combines the server origin and viewer ID, separated by a hash. Send the token only to that origin. Always include `read`. Request additional permissions such as `issues:create` individually. A session returns exactly the requested permissions plus the server's mandatory read scope. Older servers that return broader scopes after prior approvals require an upgrade.

VS Code SecretStorage holds the session and rotating refresh token. Sign out through Accounts to drop a session. To invalidate all sessions for this registration, revoke Tangent Connect under **Settings → API → Authorized apps** on your Mac. Run `npm test` for the offline tests.

Licensed under MIT or Apache-2.0, at your option.
