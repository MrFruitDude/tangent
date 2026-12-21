'use strict';

// Requests to a Tangent server. Tangent is self-hosted, so every connection carries its own
// server address (`bundle.authData.base_url`, asked for before sign-in).

const baseUrl = (bundle) => {
  const raw = (bundle.authData && bundle.authData.base_url) || (bundle.inputData && bundle.inputData.base_url) || '';
  return String(raw).trim().replace(/\/+$/, '');
};

// A GraphQL call; throws a readable error for GraphQL errors.
const gql = async (z, bundle, query, variables = {}) => {
  const response = await z.request({
    url: `${baseUrl(bundle)}/graphql`,
    method: 'POST',
    body: { query, variables },
    skipThrowForStatus: true,
  });
  let body = response.data;
  if (body === undefined || body === null) {
    try {
      body = JSON.parse(response.content);
    } catch (e) {
      throw new z.errors.Error(`Tangent answered HTTP ${response.status}`, 'ServerError', response.status);
    }
  }
  if (body.errors && body.errors.length) {
    const first = body.errors[0];
    const type = (first.extensions && first.extensions.type) || '';
    if (type === 'authentication error') {
      throw new z.errors.RefreshAuthError(first.message);
    }
    throw new z.errors.Error(first.message, type || 'GraphQLError', response.status);
  }
  return body.data;
};

// A REST call to `/api/...` (REST hooks).
const rest = async (z, bundle, method, path, body) => {
  const response = await z.request({ url: `${baseUrl(bundle)}${path}`, method, body, skipThrowForStatus: true });
  if (response.status === 404 && method === 'DELETE') {
    return { deleted: false }; // already gone: unsubscribing again is fine
  }
  if (response.status >= 400) {
    const data = response.data || {};
    const message = (data.error && data.error.message) || `Tangent answered HTTP ${response.status}`;
    throw new z.errors.Error(message, 'ApiError', response.status);
  }
  return response.data;
};

// Drop undefined and empty-string values, so an untouched optional field is not sent.
const compact = (obj) => {
  const out = {};
  for (const [k, v] of Object.entries(obj)) {
    if (v === undefined || v === null || v === '') continue;
    if (Array.isArray(v) && v.length === 0) continue;
    out[k] = v;
  }
  return out;
};

module.exports = { baseUrl, gql, rest, compact };
