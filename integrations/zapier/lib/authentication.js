'use strict';

// OAuth 2 against the user's own Tangent server. The person first gives the server address
// (`base_url`); Zapier then sends them to that server's consent page and exchanges the code
// with the app's client id and secret (registered on that server, see README.md).

const { baseUrl, gql } = require('./client');

const SCOPES = 'read,write';

const authorizeUrl = (z, bundle) => {
  const params = new URLSearchParams({
    client_id: process.env.CLIENT_ID || '',
    redirect_uri: bundle.inputData.redirect_uri,
    response_type: 'code',
    scope: SCOPES,
    state: bundle.inputData.state || '',
    // The app acts as itself: what a Zap creates shows "Zapier" as its creator, not the
    // person who connected it (an admin installs it for the workspace).
    actor: 'app',
  });
  return `${baseUrl(bundle)}/oauth/authorize?${params.toString()}`;
};

const tokenRequest = async (z, bundle, form) => {
  const response = await z.request({
    url: `${baseUrl(bundle)}/oauth/token`,
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded', accept: 'application/json' },
    body: new URLSearchParams({ client_id: process.env.CLIENT_ID || '', client_secret: process.env.CLIENT_SECRET || '', ...form }).toString(),
    skipThrowForStatus: true,
  });
  const data = response.data || JSON.parse(response.content || '{}');
  if (response.status >= 400 || !data.access_token) {
    const message = data.error_description || data.error || `the token request failed (HTTP ${response.status})`;
    if (form.grant_type === 'refresh_token') throw new z.errors.RefreshAuthError(message);
    throw new z.errors.Error(message, 'AuthenticationError', response.status);
  }
  return { access_token: data.access_token, refresh_token: data.refresh_token, base_url: baseUrl(bundle) };
};

const getAccessToken = (z, bundle) =>
  tokenRequest(z, bundle, { grant_type: 'authorization_code', code: bundle.inputData.code, redirect_uri: bundle.inputData.redirect_uri });

const refreshAccessToken = (z, bundle) => tokenRequest(z, bundle, { grant_type: 'refresh_token', refresh_token: bundle.authData.refresh_token });

const test = async (z, bundle) => {
  const data = await gql(z, bundle, 'query { viewer { id name email } organization { name } }');
  return { ...data.viewer, workspace: data.organization ? data.organization.name : null };
};

// Every request carries the connection's token.
const includeBearer = (request, z, bundle) => {
  if (bundle.authData && bundle.authData.access_token) {
    request.headers = request.headers || {};
    request.headers.Authorization = `Bearer ${bundle.authData.access_token}`;
  }
  return request;
};

module.exports = {
  config: {
    type: 'oauth2',
    fields: [
      {
        key: 'base_url',
        label: 'Server address',
        required: true,
        type: 'string',
        helpText: 'The address of your Tangent server, such as `https://tangent.example.com`.',
      },
    ],
    oauth2Config: {
      authorizeUrl,
      getAccessToken,
      refreshAccessToken,
      autoRefresh: true,
      scope: SCOPES,
    },
    test,
    connectionLabel: '{{name}} ({{workspace}})',
  },
  includeBearer,
  authorizeUrl,
  getAccessToken,
  refreshAccessToken,
  SCOPES,
};
