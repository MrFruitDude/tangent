'use strict';

// Static samples in the shape the server delivers (`data` of a webhook payload). Zap setup
// loads live ones from `/api/hooks/sample`; these are only for the editor's first view.

const team = { id: 'b3f1c2d4-0000-4000-8000-000000000001', key: 'ENG', name: 'Engineering' };
const user = { id: 'b3f1c2d4-0000-4000-8000-000000000002', name: 'Robin Park' };

module.exports = {
  issue: {
    id: 'b3f1c2d4-0000-4000-8000-000000000010',
    identifier: 'ENG-42',
    title: 'Search results skip archived projects',
    description: 'Steps to reproduce: …',
    priority: 2,
    priorityLabel: 'High',
    url: 'https://tangent.example.com/issue/ENG-42',
    teamId: team.id,
    team,
    state: { id: 'b3f1c2d4-0000-4000-8000-000000000020', name: 'In Progress', color: '#f2c94c', type: 'started' },
    assignee: { ...user, email: 'robin@example.com' },
    labels: [{ id: 'b3f1c2d4-0000-4000-8000-000000000030', name: 'Bug', color: '#eb5757' }],
    createdAt: '2026-12-01T09:30:00.000Z',
    updatedAt: '2026-12-02T14:05:00.000Z',
    record_id: 'b3f1c2d4-0000-4000-8000-000000000010',
  },
  comment: {
    id: 'b3f1c2d4-0000-4000-8000-000000000040',
    body: 'I can reproduce this on the latest build.',
    issueId: 'b3f1c2d4-0000-4000-8000-000000000010',
    issue: { id: 'b3f1c2d4-0000-4000-8000-000000000010', title: 'Search results skip archived projects', identifier: 'ENG-42' },
    user,
    createdAt: '2026-12-02T15:00:00.000Z',
    updatedAt: '2026-12-02T15:00:00.000Z',
    record_id: 'b3f1c2d4-0000-4000-8000-000000000040',
  },
  project: {
    id: 'b3f1c2d4-0000-4000-8000-000000000050',
    name: 'Faster search',
    description: 'Cut search latency in half.',
    state: 'started',
    status: 'started',
    url: 'https://tangent.example.com/project/b3f1c2d4-0000-4000-8000-000000000050',
    teams: [team],
    lead: { ...user, email: 'robin@example.com' },
    targetDate: '2027-01-31',
    createdAt: '2026-11-20T10:00:00.000Z',
    updatedAt: '2026-12-02T10:00:00.000Z',
    record_id: 'b3f1c2d4-0000-4000-8000-000000000050',
  },
  projectUpdate: {
    id: 'b3f1c2d4-0000-4000-8000-000000000060',
    body: 'Indexing is done; ranking work starts Monday.',
    health: 'onTrack',
    projectId: 'b3f1c2d4-0000-4000-8000-000000000050',
    project: { id: 'b3f1c2d4-0000-4000-8000-000000000050', name: 'Faster search' },
    user,
    url: 'https://tangent.example.com/project/b3f1c2d4-0000-4000-8000-000000000050#update-b3f1c2d4-0000-4000-8000-000000000060',
    createdAt: '2026-12-02T16:00:00.000Z',
    updatedAt: '2026-12-02T16:00:00.000Z',
    record_id: 'b3f1c2d4-0000-4000-8000-000000000060',
  },
  updateComment: {
    id: 'b3f1c2d4-0000-4000-8000-000000000070',
    body: 'Nice progress!',
    projectUpdateId: 'b3f1c2d4-0000-4000-8000-000000000060',
    projectUpdate: { id: 'b3f1c2d4-0000-4000-8000-000000000060', health: 'onTrack', project: { id: 'b3f1c2d4-0000-4000-8000-000000000050', name: 'Faster search' } },
    user,
    createdAt: '2026-12-02T16:30:00.000Z',
    updatedAt: '2026-12-02T16:30:00.000Z',
    record_id: 'b3f1c2d4-0000-4000-8000-000000000070',
  },
};
