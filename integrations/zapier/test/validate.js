'use strict';
// Checks the app definition against Zapier's schema, as `zapier validate` does first
// (functions are compiled to references the way the CLI's build does).
const { compileApp, validateApp } = require('zapier-platform-core/src/tools/schema');
const App = require('../index');
const errors = validateApp(compileApp(App));
if (errors.length) {
  for (const e of errors) console.error(`${e.property}: ${e.message}`);
  process.exit(1);
}
console.log(`app definition valid: ${Object.keys(App.triggers).length} triggers, ${Object.keys(App.creates).length} actions, ${Object.keys(App.searches).length} search`);
