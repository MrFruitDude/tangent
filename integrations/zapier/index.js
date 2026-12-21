'use strict';

// Tangent for Zapier. Triggers are REST hooks on the user's own server; actions and searches
// use its GraphQL API. See README.md.

const authentication = require('./lib/authentication');
const hooks = require('./triggers/hooks');
const lists = require('./triggers/lists');
const creates = require('./creates');
const searches = require('./searches');

const byKey = (items) => Object.fromEntries(items.map((i) => [i.key, i]));

module.exports = {
  version: require('./package.json').version,
  platformVersion: require('zapier-platform-core').version,
  authentication: authentication.config,
  beforeRequest: [authentication.includeBearer],
  triggers: byKey([...hooks, ...lists]),
  creates: byKey(creates),
  searches: byKey(searches),
};
