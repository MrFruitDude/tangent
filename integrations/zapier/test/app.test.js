'use strict';

// The Zapier app against a real local Tangent server (see test/server.js): connect with OAuth,
// turn on every trigger (REST hook subscribe), run every action, check what each trigger
// receives (signed deliveries, run through the trigger's `perform`), then turn them off.
//
//   cd server && cargo build --release
//   cd integrations/zapier && npm install && npm test

const zapier = require('zapier-platform-core');
const App = require('../index');
const { start, adminGql, adminMutate, registerApp, consent, receiver, verified, sleep } = require('./server');

const appTester = zapier.createAppTester(App);
zapier.tools.env.inject();

const REDIRECT = 'https://zapier.com/dashboard/auth/oauth/return/App000CLIAPI/';
const HOOKS = ['new_issue', 'updated_issue', 'new_comment', 'new_project', 'updated_project', 'new_project_update', 'updated_project_update', 'new_project_update_comment'];

let server;
let hookRx;
let authData;
const subs = {};
const made = {};

const bundle = (inputData = {}, extra = {}) => ({ authData, inputData, ...extra });

beforeAll(async () => {
  server = await start();
  const app = await registerApp(server, REDIRECT);
  process.env.CLIENT_ID = app.clientId;
  process.env.CLIENT_SECRET = app.clientSecret;
  hookRx = await receiver();
});

afterAll(async () => {
  if (hookRx) await hookRx.close();
  if (server) await server.stop();
});

describe('authentication', () => {
  test('OAuth: the consent page, the code exchange, the connection test and a refresh', async () => {
    const url = await appTester(App.authentication.oauth2Config.authorizeUrl, { authData: { base_url: `${server.base}/` }, inputData: { redirect_uri: REDIRECT, state: 'zap-state-1' } });
    expect(url.startsWith(`${server.base}/oauth/authorize?`)).toBe(true);
    expect(new URL(url).searchParams.get('scope')).toBe('read,write');
    expect(new URL(url).searchParams.get('actor')).toBe('app');
    const { code, state, html } = await consent(url, server.token);
    expect(state).toBe('zap-state-1');
    expect(html).toContain('Zapier');
    const tokens = await appTester(App.authentication.oauth2Config.getAccessToken, { authData: { base_url: server.base }, inputData: { code, redirect_uri: REDIRECT } });
    expect(tokens.access_token).toBeTruthy();
    expect(tokens.refresh_token).toBeTruthy();
    authData = { ...tokens, base_url: server.base };

    const me = await appTester(App.authentication.test, bundle());
    expect(me.name).toBeTruthy();

    const refreshed = await appTester(App.authentication.oauth2Config.refreshAccessToken, bundle());
    expect(refreshed.access_token).toBeTruthy();
    expect(refreshed.access_token).not.toBe(tokens.access_token);
    authData = { ...refreshed, base_url: server.base };
    await appTester(App.authentication.test, bundle());

    // A wrong token asks Zapier to refresh (RefreshAuthError), not a generic failure.
    await expect(appTester(App.authentication.test, { authData: { ...authData, access_token: 'nope' } })).rejects.toThrow();
  });
});

describe('dropdowns', () => {
  test('teams, people, labels, statuses and projects', async () => {
    const teams = await appTester(App.triggers.team_list.operation.perform, bundle());
    const tng = teams.find((t) => t.key === 'TNG');
    expect(tng).toBeTruthy();
    made.team = tng.id;
    const states = await appTester(App.triggers.state_list.operation.perform, bundle({ team_id: made.team }));
    made.started = states.find((s) => s.type === 'started').id;
    made.done = states.find((s) => s.type === 'completed').id;
    const labels = await appTester(App.triggers.label_list.operation.perform, bundle({ team_id: made.team }));
    expect(labels.length).toBeGreaterThan(0);
    made.label = labels[0];
    const users = await appTester(App.triggers.user_list.operation.perform, bundle());
    made.user = users[0];
    const projects = await appTester(App.triggers.project_list.operation.perform, bundle());
    expect(Array.isArray(projects)).toBe(true);
  });
});

describe('triggers turn on (REST hook subscribe)', () => {
  test.each(HOOKS)('%s subscribes', async (key) => {
    const op = App.triggers[key].operation;
    // Each Zap has its own hook URL.
    const targetUrl = `${hookRx.url}/${key}`;
    const res = await appTester(op.performSubscribe, bundle({ team_id: key.includes('project') ? undefined : made.team }, { targetUrl }));
    expect(res.id).toBeTruthy();
    expect(res.secret).toMatch(/^tangent_wh_/);
    expect(res.url).toBe(targetUrl);
    subs[key] = { id: res.id, secret: res.secret, url: targetUrl };
  });
});

describe('actions (INT-77)', () => {
  test('Create Issue', async () => {
    const issue = await appTester(App.creates.create_issue.operation.perform, bundle({ team_id: made.team, title: 'Zap: checkout fails on Safari', description: 'From a support form', priority: '2', label_ids: [made.label.id], assignee_id: made.user.id, due_date: '2027-01-15T00:00:00Z' }));
    expect(issue.identifier).toMatch(/^TNG-\d+$/);
    expect(issue.priority).toBe(2);
    expect(issue.labels.map((l) => l.id)).toEqual([made.label.id]);
    expect(issue.assignee.id).toBe(made.user.id);
    expect(issue.dueDate).toBe('2027-01-15');
    // Created by the app, not by the admin who connected it.
    const d = await adminGql(server, 'query($id: String!) { issue(id: $id) { creator { name } botActor { name } } }', { id: issue.id });
    expect(d.issue.creator ? d.issue.creator.name : d.issue.botActor.name).toBe('Zapier');
    made.issue = issue;
  });

  test('Update Issue (only the fields given change)', async () => {
    const issue = await appTester(App.creates.update_issue.operation.perform, bundle({ issue_id: made.issue.identifier, state_id: made.started, title: 'Zap: checkout fails on Safari 18' }));
    expect(issue.state.type).toBe('started');
    expect(issue.title).toBe('Zap: checkout fails on Safari 18');
    expect(issue.priority).toBe(2);
    expect(issue.assignee.id).toBe(made.user.id);
  });

  test('Create Comment', async () => {
    const c = await appTester(App.creates.create_comment.operation.perform, bundle({ issue_id: made.issue.id, body: 'Customer sent a screen recording.' }));
    expect(c.body).toBe('Customer sent a screen recording.');
    expect(c.issue.identifier).toBe(made.issue.identifier);
    made.comment = c;
  });

  test('Create Issue Attachment (same URL again updates it)', async () => {
    const a = await appTester(App.creates.create_attachment.operation.perform, bundle({ issue_id: made.issue.identifier, url: 'https://help.example.com/tickets/4821', title: 'Ticket #4821', subtitle: 'Open' }));
    expect(a.url).toBe('https://help.example.com/tickets/4821');
    const again = await appTester(App.creates.create_attachment.operation.perform, bundle({ issue_id: made.issue.identifier, url: 'https://help.example.com/tickets/4821', title: 'Ticket #4821', subtitle: 'Solved' }));
    expect(again.id).toBe(a.id);
    expect(again.subtitle).toBe('Solved');
  });

  test('Create Project', async () => {
    const p = await appTester(App.creates.create_project.operation.perform, bundle({ name: 'Zap: Safari fixes', team_ids: [made.team], description: 'Collected from support', status: 'planned', target_date: '2027-02-01T00:00:00Z' }));
    expect(p.name).toBe('Zap: Safari fixes');
    expect(p.state).toBe('planned');
    expect(p.targetDate).toBe('2027-02-01');
    expect(p.teams.map((t) => t.id)).toEqual([made.team]);
    made.project = p;
  });

  test('Find Issue, by identifier and by words', async () => {
    const byId = await appTester(App.searches.find_issue.operation.perform, bundle({ query: made.issue.identifier.toLowerCase() }));
    expect(byId[0].id).toBe(made.issue.id);
    const byWords = await appTester(App.searches.find_issue.operation.perform, bundle({ query: 'Safari 18' }));
    expect(byWords.map((i) => i.id)).toContain(made.issue.id);
  });

  test('a bad request shows the server’s reason', async () => {
    await expect(appTester(App.creates.update_issue.operation.perform, bundle({ issue_id: 'TNG-999999', title: 'x' }))).rejects.toThrow(/not found/i);
  });
});

describe('what each trigger receives (INT-78)', () => {
  beforeAll(async () => {
    // A person edits the project and posts, edits and comments on a project update (the app's
    // native write path, as the Mac app does).
    await adminGql(server, 'mutation($id: String!, $i: ProjectUpdateInput!) { projectUpdate(id: $id, input: $i) { success } }', { id: made.project.id, i: { statusId: 'started' } });
    await adminMutate(server, [{ entity: 'project_updates', id: 'zap-pu-1', kind: 'create', data: { project_id: made.project.id, health: 'on_track', body: 'Two of three fixes shipped.' } }]);
    await adminMutate(server, [{ entity: 'project_updates', id: 'zap-pu-1', kind: 'update', data: { health: 'at_risk', body: 'Two of three fixes shipped; the last one slipped.' } }]);
    await adminMutate(server, [{ entity: 'comments', id: 'zap-puc-1', kind: 'create', data: { project_update_id: 'zap-pu-1', body: 'What is blocking the third?' } }]);
    await hookRx.wait(9);
    await sleep(300);
  });

  // The deliveries one trigger's hook URL got, verified with its secret.
  const byUrl = (key) => hookRx.got.filter((d) => d.target === subs[key].url).map((d) => verified(d, subs[key].secret));
  const run = async (key) => {
    const out = [];
    for (const payload of byUrl(key)) out.push(...(await appTester(App.triggers[key].operation.perform, bundle({}, { cleanedRequest: payload }))));
    return out;
  };

  test('New Issue: only creates', async () => {
    const items = await run('new_issue');
    expect(items.map((i) => i.title)).toEqual(['Zap: checkout fails on Safari']);
    expect(items[0].identifier).toBe(made.issue.identifier);
    expect(items[0].team.key).toBe('TNG');
  });

  test('Updated Issue: the change, with what it was before', async () => {
    const items = await run('updated_issue');
    expect(items.length).toBe(1);
    expect(items[0].record_id).toBe(made.issue.id);
    expect(items[0].state.type).toBe('started');
    expect(items[0].updated_from.title).toBe('Zap: checkout fails on Safari');
  });

  test('New Issue Comment', async () => {
    const items = await run('new_comment');
    expect(items.map((c) => c.body)).toEqual(['Customer sent a screen recording.']);
    expect(items[0].issue.identifier).toBe(made.issue.identifier);
  });

  test('New Project and Updated Project', async () => {
    expect((await run('new_project')).map((p) => p.name)).toEqual(['Zap: Safari fixes']);
    // The status change, then the project's health and last-update time as the update posts.
    const upd = await run('updated_project');
    expect(upd.every((p) => p.record_id === made.project.id)).toBe(true);
    const status = upd.find((p) => p.updated_from.status !== undefined);
    expect(status.updated_from.status).toBe('planned');
    expect(status.state).toBe('started');
    expect(new Set(upd.map((p) => p.id)).size).toBe(upd.length);
  });

  test('New Project Update, Updated Project Update, New Project Update Comment', async () => {
    const created = await run('new_project_update');
    expect(created.map((u) => u.body)).toEqual(['Two of three fixes shipped.']);
    expect(created[0].project.name).toBe('Zap: Safari fixes');
    expect(created[0].health).toBe('onTrack');
    const edited = await run('updated_project_update');
    expect(edited.map((u) => u.health)).toEqual(['atRisk']);
    const comments = await run('new_project_update_comment');
    expect(comments.map((c) => c.body)).toEqual(['What is blocking the third?']);
    // The issue comment trigger does not fire for comments on updates.
    expect((await run('new_comment')).length).toBe(1);
  });

  test('a forged delivery is rejected by verification', () => {
    const d = hookRx.got.find((x) => x.target === subs.new_issue.url);
    expect(() => verified({ ...d, raw: Buffer.from(d.raw.toString().replace('Safari', 'Chrome')) }, subs.new_issue.secret)).toThrow(/signature/);
  });

  test('performList returns live samples in the same shape', async () => {
    const list = await appTester(App.triggers.new_issue.operation.performList, bundle({ team_id: made.team }));
    expect(list[0].id).toBe(made.issue.id);
    const delivered = (await run('new_issue'))[0];
    for (const k of ['identifier', 'title', 'url', 'team', 'state', 'labels', 'priorityLabel']) {
      expect(list[0]).toHaveProperty(k);
      expect(delivered).toHaveProperty(k);
    }
    const updates = await appTester(App.triggers.new_project_update.operation.performList, bundle());
    expect(updates[0].body).toContain('slipped');
    const ucomments = await appTester(App.triggers.new_project_update_comment.operation.performList, bundle());
    expect(ucomments.map((c) => c.body)).toEqual(['What is blocking the third?']);
  });
});

describe('triggers turn off (unsubscribe)', () => {
  test('every hook is removed and nothing more arrives', async () => {
    for (const key of HOOKS) {
      await appTester(App.triggers[key].operation.performUnsubscribe, bundle({}, { subscribeData: { id: subs[key].id } }));
    }
    // Unsubscribing twice is harmless.
    await appTester(App.triggers.new_issue.operation.performUnsubscribe, bundle({}, { subscribeData: { id: subs.new_issue.id } }));
    const before = hookRx.got.length;
    await appTester(App.creates.create_issue.operation.perform, bundle({ team_id: made.team, title: 'After the Zap is off' }));
    await sleep(500);
    expect(hookRx.got.length).toBe(before);
  });
});
