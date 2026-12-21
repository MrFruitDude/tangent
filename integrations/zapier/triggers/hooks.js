'use strict';

// Instant triggers. Each one is a REST hook on the Tangent server (`POST /api/hooks` when a
// Zap turns on, `DELETE /api/hooks/{id}` when it turns off). The server sends only the
// resource type and action the trigger asks for, from the teams the person can see, and
// `GET /api/hooks/sample` returns recent records in the same shape for Zap setup.

const { rest } = require('../lib/client');
const samples = require('./samples');

const teamField = {
  key: 'team_id',
  label: 'Team',
  required: false,
  dynamic: 'team_list.id.name',
  helpText: 'Only events from this team. Leave empty for every team you can see.',
};

// One record from a delivery's or a sample's `data`. Updated triggers get an id per change
// (the change's time, which a retried delivery keeps), so Zapier's de-duplication lets every
// edit through once; the record's own id stays in `record_id`.
const record = (data, updated, changedAt) => {
  const out = { ...data, record_id: data.id };
  if (updated) out.id = `${data.id}:${changedAt || data.updatedAt || data.updated_at || ''}`;
  return out;
};

const hookTrigger = ({ key, noun, label, description, event, type, action, accept, sample, team = true }) => ({
  key,
  noun,
  display: { label, description },
  operation: {
    type: 'hook',
    inputFields: team ? [teamField] : [],
    performSubscribe: (z, bundle) =>
      rest(z, bundle, 'POST', '/api/hooks', {
        url: bundle.targetUrl,
        event,
        teamId: bundle.inputData.team_id || undefined,
        label: `Zapier: ${label}`,
      }),
    performUnsubscribe: (z, bundle) => rest(z, bundle, 'DELETE', `/api/hooks/${encodeURIComponent(bundle.subscribeData.id)}`),
    perform: (z, bundle) => {
      const payload = bundle.cleanedRequest || {};
      if (payload.type !== type || payload.action !== action || !payload.data) return [];
      if (accept && !accept(payload.data)) return [];
      const item = record(payload.data, action === 'update', payload.createdAt);
      if (payload.updatedFrom) item.updated_from = payload.updatedFrom;
      if (payload.actor) item.actor = payload.actor;
      return [item];
    },
    performList: async (z, bundle) => {
      const qs = new URLSearchParams({ event, limit: '10' });
      if (bundle.inputData.team_id) qs.set('teamId', bundle.inputData.team_id);
      const res = await rest(z, bundle, 'GET', `/api/hooks/sample?${qs.toString()}`);
      return (res.data || []).filter((d) => !accept || accept(d)).map((d) => record(d, action === 'update'));
    },
    sample,
  },
});

const onIssue = (d) => !d.projectUpdate && !!(d.issueId || d.issue);
const onProjectUpdate = (d) => !!(d.projectUpdateId || d.projectUpdate);

module.exports = [
  hookTrigger({ key: 'new_issue', noun: 'Issue', label: 'New Issue', description: 'Triggers when an issue is created.', event: 'issue.created', type: 'Issue', action: 'create', sample: samples.issue }),
  hookTrigger({ key: 'updated_issue', noun: 'Issue', label: 'Updated Issue', description: 'Triggers when an issue changes (title, status, assignee, priority, labels and more).', event: 'issue.updated', type: 'Issue', action: 'update', sample: { ...samples.issue, id: `${samples.issue.id}:${samples.issue.updatedAt}`, record_id: samples.issue.id } }),
  hookTrigger({ key: 'new_comment', noun: 'Comment', label: 'New Issue Comment', description: 'Triggers when someone comments on an issue (new comments, not edits).', event: 'comment.created', type: 'Comment', action: 'create', accept: onIssue, sample: samples.comment }),
  hookTrigger({ key: 'new_project', noun: 'Project', label: 'New Project', description: 'Triggers when a project is created.', event: 'project.created', type: 'Project', action: 'create', sample: samples.project }),
  hookTrigger({ key: 'updated_project', noun: 'Project', label: 'Updated Project', description: 'Triggers when a project changes (name, status, lead, dates and more).', event: 'project.updated', type: 'Project', action: 'update', sample: { ...samples.project, id: `${samples.project.id}:${samples.project.updatedAt}`, record_id: samples.project.id } }),
  hookTrigger({ key: 'new_project_update', noun: 'Project Update', label: 'New Project Update', description: 'Triggers when someone posts a project update.', event: 'project_update.created', type: 'ProjectUpdate', action: 'create', sample: samples.projectUpdate }),
  hookTrigger({ key: 'updated_project_update', noun: 'Project Update', label: 'Updated Project Update', description: 'Triggers when a project update is edited.', event: 'project_update.updated', type: 'ProjectUpdate', action: 'update', sample: { ...samples.projectUpdate, id: `${samples.projectUpdate.id}:${samples.projectUpdate.updatedAt}`, record_id: samples.projectUpdate.id } }),
  hookTrigger({ key: 'new_project_update_comment', noun: 'Comment', label: 'New Project Update Comment', description: 'Triggers when someone comments on a project update.', event: 'comment.created', type: 'Comment', action: 'create', accept: onProjectUpdate, sample: samples.updateComment }),
];
module.exports.record = record;
