'use strict';

// Hidden triggers that fill the dropdowns (teams, people, labels, statuses, projects).

const { gql } = require('../lib/client');

const list = ({ key, noun, query, pick, sample }) => ({
  key,
  noun,
  display: { label: `List ${noun}s`, description: `Lists ${noun.toLowerCase()}s for dropdowns.`, hidden: true },
  operation: {
    perform: async (z, bundle) => pick(await gql(z, bundle, query), bundle),
    sample,
  },
});

module.exports = [
  list({
    key: 'team_list',
    noun: 'Team',
    query: 'query { teams(first: 250) { nodes { id key name } } }',
    pick: (d) => d.teams.nodes.map((t) => ({ id: t.id, name: `${t.name} (${t.key})`, key: t.key })),
    sample: { id: 'team-id', name: 'Engineering (ENG)', key: 'ENG' },
  }),
  list({
    key: 'user_list',
    noun: 'User',
    query: 'query { users(first: 250) { nodes { id name email active } } }',
    pick: (d) => d.users.nodes.filter((u) => u.active !== false).map((u) => ({ id: u.id, name: u.email ? `${u.name} <${u.email}>` : u.name })),
    sample: { id: 'user-id', name: 'Robin Park <robin@example.com>' },
  }),
  list({
    key: 'label_list',
    noun: 'Label',
    query: 'query { issueLabels(first: 250) { nodes { id name team { id key } } } }',
    pick: (d, bundle) =>
      d.issueLabels.nodes
        .filter((l) => !bundle.inputData.team_id || !l.team || l.team.id === bundle.inputData.team_id)
        .map((l) => ({ id: l.id, name: l.team ? `${l.name} (${l.team.key})` : l.name })),
    sample: { id: 'label-id', name: 'Bug' },
  }),
  list({
    key: 'state_list',
    noun: 'Status',
    query: 'query { workflowStates(first: 250) { nodes { id name type team { id key } } } }',
    pick: (d, bundle) =>
      d.workflowStates.nodes
        .filter((s) => !bundle.inputData.team_id || (s.team && s.team.id === bundle.inputData.team_id))
        .map((s) => ({ id: s.id, name: `${s.name} (${s.team ? s.team.key : ''})`, type: s.type })),
    sample: { id: 'state-id', name: 'In Progress (ENG)', type: 'started' },
  }),
  list({
    key: 'project_list',
    noun: 'Project',
    query: 'query { projects(first: 250) { nodes { id name } } }',
    pick: (d) => d.projects.nodes.map((p) => ({ id: p.id, name: p.name })),
    sample: { id: 'project-id', name: 'Faster search' },
  }),
];
